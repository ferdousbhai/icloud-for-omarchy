//! `icloud reminders` against the fake CloudKit server
//! (examples/fake_reminders.rs) through `icloud-session`'s mock mode: no
//! D-Bus, no Apple account, a temporary data directory, and a stand-in
//! `omarchy-notification-send` that records what it was asked to show.

#[path = "../../reminders/examples/fake_reminders.rs"]
mod fake;

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Arc;

use icloud_app::testing::{app_command, code, envelope, failure, stderr, stdout, write_script};
use icloud_reminders::cloudkit::Record;
use icloud_reminders::model::{List, Parsed, Reminder};
use icloud_reminders::store::Cache;
use icloud_session::time::now_ms;
use serde_json::{Value, json};

const MINUTE: i64 = 60_000;

struct Env {
    base: String,
    state: Arc<fake::State>,
    dir: icloud_session::temp::TempDir,
}

/// A seeded fake server of its own per test; the binary runs with TZ=UTC.
fn start() -> Env {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let state = Arc::new(fake::State::seeded(now_ms(), 0));
    let s = state.clone();
    std::thread::spawn(move || fake::serve_with(listener, s));
    let dir = icloud_session::temp::tempdir().unwrap();
    // The stand-in for Omarchy's notifier: one argument per line, then ---.
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = dir.path().join("notifications.log");
    write_script(
        &bin.join("omarchy-notification-send"),
        &format!(
            "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done >> '{0}'\necho --- >> '{0}'\n",
            log.display()
        ),
    );
    Env { base, state, dir }
}

impl Env {
    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn run(&self, args: &[&str]) -> Output {
        run_at(&self.base, self.dir.path(), args)
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert_eq!(code(&out), 0, "{args:?}: {}", stderr(&out));
        stdout(&out)
    }

    /// The `data` of the JSON envelope on stdout (the default when piped).
    fn json(&self, args: &[&str]) -> Value {
        let out = self.run(args);
        assert_eq!(code(&out), 0, "{args:?}: {}", stderr(&out));
        let v = envelope(&out.stdout);
        assert_eq!(v["ok"], true, "{args:?}");
        assert!(v["summary"].is_string(), "{args:?}");
        v["data"].clone()
    }

    /// A failed run: its exit code (1, as every failure's) and the `error`
    /// of the object on stderr, stdout holding nothing.
    fn fails(&self, args: &[&str]) -> (i32, Value) {
        let out = self.run(args);
        let v = failure(&out);
        (code(&out), v["error"].clone())
    }

    /// The `op`s sent, in order.
    fn ops(&self) -> Vec<String> {
        self.state
            .requests()
            .iter()
            .map(|r| r["op"].as_str().unwrap().to_owned())
            .collect()
    }

    fn sent(&self, op: &str) -> Vec<Value> {
        self.state
            .requests()
            .into_iter()
            .filter(|r| r["op"] == op)
            .map(|r| r["body"].clone())
            .collect()
    }

    /// Starts `background` with the fake holding back the answer to its
    /// `nth` write (which it applies), and returns once that write is in.
    fn background_held_at_write(&self, nth: usize) -> std::process::Child {
        let number = self.sent("records/modify").len() + nth;
        *self.state.hold_modify.lock().unwrap() = Some(number);
        let mut child = command_at(&self.base, self.dir.path(), &["background"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        // Applied: the record carries a tag newer than the one sent.
        let written = || {
            let sent = self.sent("records/modify");
            let record = &sent.get(number - 1)?["operations"][0]["record"];
            let stored = self.state.record(record["recordName"].as_str()?)?;
            (stored["recordChangeTag"] != record["recordChangeTag"]).then_some(())
        };
        let mut tries = 0;
        while written().is_none() && tries < 2000 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            tries += 1;
        }
        if written().is_none() {
            let _ = child.kill();
            let _ = child.wait();
            panic!("write {number} never arrived: {:?}", self.ops());
        }
        child
    }

    fn release_writes(&self) {
        *self.state.hold_modify.lock().unwrap() = None;
    }

    fn creates(&self) -> usize {
        self.sent("records/modify")
            .iter()
            .filter(|m| m["operations"][0]["operationType"] == "create")
            .count()
    }

    fn notifications(&self) -> Vec<Vec<String>> {
        let log = std::fs::read_to_string(self.dir.path().join("notifications.log")).unwrap_or_default();
        log.split("---\n")
            .filter(|n| !n.is_empty())
            .map(|n| n.lines().map(str::to_owned).collect())
            .collect()
    }
}

/// The binary against the fake server (see [`command`]), with `TZ=UTC` and
/// a `PATH` of the stand-in notifier alone (Omarchy installs the real one
/// in /usr/bin, and it must never run here).
fn run_at(base: &str, tmp: &Path, args: &[&str]) -> Output {
    command_at(base, tmp, args).output().unwrap()
}

fn command_at(base: &str, tmp: &Path, args: &[&str]) -> std::process::Command {
    let mut c = app_command(env!("CARGO_BIN_EXE_icloud"), "reminders", base, tmp);
    c.args(args)
        .env("TZ", "UTC")
        .env("PATH", tmp.join("bin"))
        .env_remove("OMARCHY_PATH");
    c
}

/// The live reminders as iCloud (the fake) holds them now.
fn in_icloud(env: &Env) -> (Vec<List>, Vec<Reminder>) {
    let (mut lists, mut reminders) = (Vec::new(), Vec::new());
    for v in env.state.records() {
        let r = Record::from_value(&v).unwrap();
        if r.is_type("List") {
            lists.extend(List::from_record(&r).unwrap());
        } else if let Parsed::Live(rem) = Reminder::from_record(&r).unwrap() {
            reminders.push(*rem);
        }
    }
    (lists, reminders)
}

/// The titles of a list's live reminders in iCloud, open and completed;
/// the list by name (ignoring case) or ID.
fn all_titles(env: &Env, list: &str) -> Vec<String> {
    let (lists, reminders) = in_icloud(env);
    let list = lists
        .iter()
        .find(|l| l.name.eq_ignore_ascii_case(list) || l.id == format!("List/{list}"))
        .unwrap_or_else(|| panic!("no list {list}"));
    reminders
        .into_iter()
        .filter(|r| r.list_id == list.id)
        .map(|r| r.title)
        .collect()
}

/// The live reminder in iCloud of this ID or title (ignoring case).
fn reminder(env: &Env, query: &str) -> Reminder {
    in_icloud(env)
        .1
        .into_iter()
        .find(|r| r.uuid() == query || r.title.eq_ignore_ascii_case(query))
        .unwrap_or_else(|| panic!("no reminder {query}"))
}

/// The titles the cache holds.
fn cached_titles(env: &Env) -> Vec<String> {
    let cache: Cache = serde_json::from_slice(&std::fs::read(env.data().join("cache.json")).unwrap()).unwrap();
    cache.reminders.into_values().map(|r| r.title).collect()
}

/// A change the phone made after this computer's last sync, which the next
/// sync does not fetch: this computer still holds the record's old tag.
fn unseen(env: &Env, record: Value) {
    env.state.put(record.clone());
    let tag = env.state.record(record["recordName"].as_str().unwrap()).unwrap()["recordChangeTag"]
        .as_str()
        .unwrap()
        .replace("tag-", "tok-");
    let path = env.data().join("cache.json");
    let mut c: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    c["sync_token"] = json!(tag);
    std::fs::write(&path, c.to_string()).unwrap();
}

fn file_of(env: &Env, name: &str) -> PathBuf {
    env.dir.path().join("home/Documents/Reminders").join(name)
}

#[test]
fn sync_applies_an_edited_file_at_once() {
    let env = start();
    // The first sync writes the folder.
    let out = env.json(&["sync"]);
    assert_eq!(
        out["folder"]["written"],
        json!(["Groceries.md", "Reminders.md"]),
        "{out}"
    );
    let path = file_of(&env, "Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    // An agent ticks Eggs, adds one with notes and a due date, and removes Milk.
    let milk = text.lines().find(|l| l.starts_with("- [ ] Milk")).unwrap().to_owned();
    let edited = text
        .replace(&format!("{milk}\n    Oat, 2 cartons\n"), "")
        .replace("- [ ] Eggs", "- [x] Eggs")
        + "- [ ] Bread 📅 2030-01-02 09:30\n    Rye\n";
    std::fs::write(&path, edited).unwrap();

    let out = env.run(&["sync"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v = envelope(&out.stdout);
    assert_eq!(
        v["summary"],
        "Synced: 2 lists, 5 reminders (0 changed); Folder: 1 added, 1 edited, 1 deleted in iCloud; 1 file(s) written"
    );
    assert_eq!(
        v["data"]["folder"],
        json!({"added": 1, "edited": 1, "deleted": 1, "written": ["Groceries.md"], "restored": [], "warnings": [],
               "lists_created": [], "lists_renamed": [], "lists_deleted": [], "lists_kept": []})
    );
    let mut titles = all_titles(&env, "Groceries");
    titles.sort();
    assert_eq!(titles, ["Bread", "Eggs"]);
    assert!(reminder(&env, "REM-EGGS").completed);
    let bread = reminder(&env, "bread");
    assert_eq!(bread.notes, "Rye");
    assert_eq!(bread.due.unwrap().date().to_string(), "2030-01-02");
    let deleted = env.state.record("Reminder/REM-MILK").unwrap();
    assert_eq!(deleted["fields"]["Deleted"]["value"], 1);

    // Applied once: the next sync has nothing to send.
    let sent = modifies(&env);
    let out = env.json(&["sync"]);
    assert_eq!(out["folder"]["written"], json!([]));
    assert_eq!(modifies(&env), sent);
    // In text mode the summary is the output.
    let text = env.ok(&["sync", "--styled"]);
    assert!(
        text.starts_with("Synced: 2 lists, 5 reminders (0 changed); Folder: 0 added"),
        "{text}"
    );
}

#[test]
fn sync_reports_a_refused_removal_with_its_data_and_exit_1() {
    let env = start();
    for n in 0..6 {
        env.state.put(fake::reminder(
            &format!("REM-EXTRA-{n}"),
            "List/LIST-GROCERIES",
            &format!("Extra number {n}"),
            "",
            None,
            now_ms(),
        ));
    }
    env.json(&["sync"]);
    let path = file_of(&env, "Groceries.md");
    std::fs::write(&path, "# Groceries\n\n- [ ] Bread\n").unwrap();

    let out = env.run(&["sync"]);
    assert_eq!(code(&out), 1, "{}", stderr(&out));
    let v = envelope(&out.stdout);
    assert_eq!(v["ok"], true, "the data comes with the exit code");
    let folder = &v["data"]["folder"];
    assert_eq!(
        folder["restored"],
        json!([{"list": "Groceries", "file": "Groceries.md", "kept": 8}])
    );
    assert_eq!(
        (folder["deleted"].as_i64(), folder["added"].as_i64()),
        (Some(0), Some(1))
    );
    assert_eq!(all_titles(&env, "Groceries").len(), 9);
    assert!(
        stderr(&out).contains("Groceries.md no longer listed 8 reminders"),
        "{}",
        stderr(&out)
    );
    assert!(std::fs::read_to_string(&path).unwrap().contains("- [ ] Extra number 5"));
    // The phone's owner is told too, as when the timer refuses it.
    let said = env.notifications();
    assert!(said[0].iter().any(|a| a.contains("Groceries.md restored")), "{said:?}");
    // Put back: the next sync is clean.
    let out = env.run(&["sync"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
}

/// Leaves a file as if written a minute ago: settled.
fn settle(path: &Path) {
    let then = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(then)
        .unwrap();
}

/// The list operations sent: `(operationType, recordName, fields)`.
fn list_writes(env: &Env) -> Vec<(String, String, Value)> {
    env.sent("records/modify")
        .iter()
        .flat_map(|m| m["operations"].as_array().unwrap().clone())
        .filter(|op| op["record"]["recordType"] == "List")
        .map(|op| {
            (
                op["operationType"].as_str().unwrap().to_owned(),
                op["record"]["recordName"].as_str().unwrap().to_owned(),
                op["record"]["fields"].clone(),
            )
        })
        .collect()
}

#[test]
fn a_new_file_makes_a_list_once_it_has_settled() {
    let env = start();
    env.json(&["sync"]);
    let path = file_of(&env, "Hardware.md");
    std::fs::write(&path, "# Hardware\n\n- [ ] Screws\n- [x] Glue\n").unwrap();
    // Just written: it may still be being written. sync says it waits.
    let out = env.run(&["sync"]);
    assert_eq!(code(&out), 1, "{}", stderr(&out));
    let warnings = envelope(&out.stdout)["data"]["folder"]["warnings"].clone();
    assert!(
        warnings[0]
            .as_str()
            .unwrap()
            .starts_with("Hardware.md: not read yet, as it changed in the last 10 seconds"),
        "{warnings}"
    );
    assert_eq!(env.creates(), 0);
    // The timer says nothing about it, and makes it once it has settled.
    assert_eq!(env.json(&["background", "--sync"])["folder"]["warnings"], json!([]));
    settle(&path);
    let out = env.json(&["background"]);
    assert_eq!(out["synced"], true, "a new file syncs at once: {out}");
    assert_eq!(out["folder"]["lists_created"], json!(["Hardware"]), "{out}");
    assert_eq!(out["folder"]["added"], 2, "{out}");
    let mut titles = all_titles(&env, "Hardware");
    titles.sort();
    assert_eq!(titles, ["Glue", "Screws"]);
    assert!(reminder(&env, "Glue").completed);
    // Made as icloud.com makes one, its name marked encrypted.
    let writes = list_writes(&env);
    assert_eq!(writes.len(), 1, "{writes:?}");
    let (op, id, fields) = &writes[0];
    assert_eq!(op, "create");
    assert!(id.starts_with("List/"), "{id}");
    assert_eq!(
        fields["Name"],
        json!({"type": "STRING", "value": "Hardware", "isEncrypted": true})
    );
    assert_eq!(fields["IsGroup"]["value"], 0);
    assert_eq!(fields["IsLinkedToAccount"]["value"], 1);
    assert_eq!(fields["SortingStyle"]["value"], "manual");
    let (lists, _) = in_icloud(&env);
    let hardware = lists.iter().find(|l| l.name == "Hardware").unwrap();
    assert_eq!(hardware.color.as_deref(), Some("#007AFF"));
    // The file is the list's now, as this program writes it.
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("# Hardware\n\n- [ ] Screws\n"), "{text}");
    let sent = modifies(&env);
    let out = env.json(&["background", "--sync"]);
    assert_eq!(modifies(&env), sent, "{out}");
    assert_eq!(out["folder"]["lists_created"], json!([]));
}

#[test]
fn a_new_file_named_like_a_list_makes_none_and_is_said_once() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("groceries.md");
    std::fs::write(&path, "- [ ] Rice\n").unwrap();
    settle(&path);
    let out = env.json(&["background", "--sync"]);
    let warnings = out["folder"]["warnings"].as_array().unwrap();
    assert!(
        warnings.len() == 1
            && warnings[0]
                .as_str()
                .unwrap()
                .starts_with("groceries.md: no list was made of it, as the list \"Groceries\" has this name"),
        "{out}"
    );
    assert_eq!(env.creates(), 0);
    // Said once, and no reason to sync every minute.
    assert_eq!(env.json(&["background", "--sync"])["folder"]["warnings"], json!([]));
    let state: icloud_reminders::folder::State =
        serde_json::from_slice(&std::fs::read(env.data().join("folder.json")).unwrap()).unwrap();
    assert!(!icloud_reminders::folder::pending(&state, &dir));
    // Renamed to a name of its own, it is a list.
    let to = dir.join("Rice.md");
    std::fs::rename(&path, &to).unwrap();
    let out = env.json(&["background", "--sync"]);
    assert_eq!(out["folder"]["lists_created"], json!(["Rice"]), "{out}");
    assert_eq!(all_titles(&env, "Rice"), ["Rice"]);
}

#[test]
fn a_list_made_in_the_app_takes_a_file_of_its_name_already_there() {
    let env = start();
    env.json(&["sync"]);
    let path = file_of(&env, "Hardware.md");
    std::fs::write(&path, "# Hardware\n\n- [ ] Screws\n").unwrap();
    settle(&path);
    // The phone made the list first: the file is its own, and adds.
    env.state
        .put(fake::list("List/LIST-HARDWARE", "Hardware", &[], "#34C759"));
    let out = env.json(&["sync"]);
    assert_eq!(out["folder"]["added"], 1, "{out}");
    assert_eq!(out["folder"]["lists_created"], json!([]), "{out}");
    assert_eq!(all_titles(&env, "Hardware"), ["Screws"]);
    assert_eq!(list_writes(&env), []);
}

#[test]
fn a_renamed_file_renames_its_list_and_keeps_its_reminders() {
    let env = start();
    let dir = folder(&env);
    let text = std::fs::read_to_string(dir.join("Groceries.md")).unwrap();
    std::fs::remove_file(dir.join("Groceries.md")).unwrap();
    // Renamed on the phone, and Eggs ticked: the heading is not the name.
    std::fs::write(dir.join("Food.md"), text.replace("- [ ] Eggs", "- [x] Eggs")).unwrap();
    settle(&dir.join("Food.md"));
    let out = env.json(&["background"]);
    assert_eq!(
        out["folder"]["lists_renamed"],
        json!([{"from": "Groceries", "to": "Food"}]),
        "{out}"
    );
    assert_eq!(out["folder"]["edited"], 1, "{out}");
    assert_eq!(
        (out["folder"]["added"].as_i64(), out["folder"]["deleted"].as_i64()),
        (Some(0), Some(0)),
        "{out}"
    );
    let writes = list_writes(&env);
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert_eq!(writes[0].0, "update");
    assert_eq!(writes[0].1, "List/LIST-GROCERIES");
    let names: Vec<&String> = writes[0].2.as_object().unwrap().keys().collect();
    assert_eq!(names, ["Name", "ResolutionTokenMap"]);
    assert_eq!(writes[0].2["Name"]["value"], "Food");
    // The same list and reminders, the tick applied.
    let eggs = reminder(&env, "REM-EGGS");
    assert!(eggs.completed);
    assert_eq!(eggs.list_id, "List/LIST-GROCERIES");
    assert_eq!(file_names(&dir), ["Food.md", "Reminders.md"]);
    let food = std::fs::read_to_string(dir.join("Food.md")).unwrap();
    assert!(food.starts_with("# Food\n"), "{food}");
    let sent = modifies(&env);
    env.json(&["background", "--sync"]);
    assert_eq!(modifies(&env), sent);
}

impl Env {
    /// `background --sync` with the folder's clock `ms` ahead.
    fn background_at(&self, ms: i64) -> Value {
        let out = command_at(&self.base, self.dir.path(), &["background", "--sync", "--json"])
            .env(icloud_reminders::folder::CLOCK, ms.to_string())
            .output()
            .unwrap();
        assert_eq!(code(&out), 0, "{}", stderr(&out));
        envelope(&out.stdout)["data"].clone()
    }

    fn list_deleted(&self, id: &str) -> bool {
        self.state.record(id).unwrap()["fields"]["Deleted"]["value"] == 1
    }
}

#[test]
fn a_removed_file_deletes_its_list_and_reminders_once_gone_on_two_runs_apart() {
    let env = start();
    let dir = folder(&env);
    std::fs::remove_file(dir.join("Groceries.md")).unwrap();
    // Gone once: nothing yet, and the file is not written back.
    let out = env.background_at(0);
    assert_eq!(out["folder"]["lists_deleted"], json!([]), "{out}");
    assert!(!dir.join("Groceries.md").exists());
    // Gone again, but not 50 seconds later: still nothing.
    let out = env.background_at(30_000);
    assert_eq!(out["folder"]["lists_deleted"], json!([]), "{out}");
    assert_eq!(modifies(&env), 0);
    let out = env.background_at(60_000);
    assert_eq!(
        out["folder"]["lists_deleted"],
        json!([{"list": "Groceries", "file": "Groceries.md", "reminders": 2}]),
        "{out}"
    );
    assert!(env.list_deleted("List/LIST-GROCERIES"));
    for r in ["Reminder/REM-MILK", "Reminder/REM-EGGS"] {
        assert_eq!(env.state.record(r).unwrap()["fields"]["Deleted"]["value"], 1, "{r}");
    }
    // The list last, its Deleted alone.
    let writes = list_writes(&env);
    assert_eq!(writes.len(), 1, "{writes:?}");
    let names: Vec<&String> = writes[0].2.as_object().unwrap().keys().collect();
    assert_eq!(names, ["Deleted", "ResolutionTokenMap"]);
    let ops = env.sent("records/modify");
    assert_eq!(ops.last().unwrap()["operations"][0]["record"]["recordType"], "List");
    let said = env.notifications();
    assert!(
        said.iter()
            .any(|n| n.iter().any(|a| a == "Deleted list Groceries and its 2 reminders")),
        "{said:?}"
    );
    assert_eq!(file_names(&dir), ["Reminders.md"]);
    assert!(
        !reminder(&env, "Call the dentist").completed,
        "the other list is untouched"
    );
    let sent = modifies(&env);
    let out = env.background_at(120_000);
    assert_eq!(modifies(&env), sent, "{out}");
    assert_eq!(out["folder"]["warnings"], json!([]), "{out}");
}

#[test]
fn a_file_away_for_a_moment_deletes_nothing() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    env.background_at(0);
    std::fs::write(&path, &text).unwrap();
    env.background_at(60_000);
    // Gone again: the time is counted from now, not from the first time.
    std::fs::remove_file(&path).unwrap();
    let out = env.background_at(120_000);
    assert_eq!(out["folder"]["lists_deleted"], json!([]), "{out}");
    std::fs::write(&path, &text).unwrap();
    let out = env.background_at(180_000);
    assert_eq!(out["folder"]["lists_deleted"], json!([]), "{out}");
    assert_eq!(modifies(&env), 0);
    assert!(!env.list_deleted("List/LIST-GROCERIES"));
}

#[test]
fn files_gone_together_delete_nothing_and_are_written_back() {
    let env = start();
    let dir = folder(&env);
    std::fs::remove_file(dir.join("Groceries.md")).unwrap();
    std::fs::remove_file(dir.join("Reminders.md")).unwrap();
    let out = env.run(&["sync"]);
    assert_eq!(code(&out), 1, "{}", stderr(&out));
    let folder = &envelope(&out.stdout)["data"]["folder"];
    assert_eq!(folder["lists_kept"].as_array().unwrap().len(), 2, "{folder}");
    assert!(
        folder["lists_kept"][0]["why"]
            .as_str()
            .unwrap()
            .contains("2 list files are gone at once"),
        "{folder}"
    );
    assert_eq!(file_names(&dir), ["Groceries.md", "Reminders.md"]);
    let said = env.notifications();
    assert!(
        said.iter()
            .any(|n| n.iter().any(|a| a == "Reminders: Groceries.md put back")),
        "{said:?}"
    );
    // The whole folder gone: the same.
    std::fs::remove_dir_all(&dir).unwrap();
    let out = env.background_at(60_000);
    assert!(
        out["folder"]["lists_kept"][0]["why"]
            .as_str()
            .unwrap()
            .contains("whole folder was gone"),
        "{out}"
    );
    assert_eq!(file_names(&dir), ["Groceries.md", "Reminders.md"]);
    assert_eq!(modifies(&env), 0);
}

#[test]
fn a_file_put_back_by_a_run_killed_before_writing_it_is_still_not_deleted() {
    // Seed 461 of the model: the folder removed, and the run that refused
    // to delete killed after writing only the first file back.
    let env = start();
    let dir = folder(&env);
    std::fs::remove_dir_all(&dir).unwrap();
    let out = command_at(&env.base, env.dir.path(), &["background", "--sync"])
        .env(icloud_reminders::folder::CRASH_AT, "file-written")
        .output()
        .unwrap();
    assert_eq!(code(&out), 86, "{}", stderr(&out));
    assert_eq!(file_names(&dir).len(), 1);
    for at in [60_000, 120_000, 180_000] {
        let out = env.background_at(at);
        assert_eq!(out["folder"]["lists_deleted"], json!([]), "{out}");
    }
    assert_eq!(file_names(&dir), ["Groceries.md", "Reminders.md"]);
    assert_eq!(modifies(&env), 0);
}

#[test]
fn the_last_list_file_and_a_shared_list_s_file_delete_nothing() {
    let env = start();
    let dir = folder(&env);
    env.state.share("List/LIST-GROCERIES");
    std::fs::remove_file(dir.join("Groceries.md")).unwrap();
    let out = env.background_at(0);
    assert!(
        out["folder"]["lists_kept"][0]["why"]
            .as_str()
            .unwrap()
            .contains("shared"),
        "{out}"
    );
    assert!(dir.join("Groceries.md").exists());
    // A list's file alone in the folder is not deleted either.
    env.state.purge("List/LIST-GROCERIES");
    env.background_at(60_000);
    assert_eq!(file_names(&dir), ["Reminders.md"]);
    std::fs::remove_file(dir.join("Reminders.md")).unwrap();
    let out = env.background_at(120_000);
    assert!(
        out["folder"]["lists_kept"][0]["why"]
            .as_str()
            .unwrap()
            .contains("no other list's file"),
        "{out}"
    );
    assert!(dir.join("Reminders.md").exists());
    assert_eq!(modifies(&env), 0);
}

#[test]
fn a_group_has_no_file() {
    let env = start();
    let mut group = fake::list("List/GROUP", "Home", &[], "#34C759");
    group["fields"]["IsGroup"] = json!({ "type": "INT64", "value": 1 });
    env.state.put(group);
    let dir = folder(&env);
    assert_eq!(file_names(&dir), ["Groceries.md", "Reminders.md"]);
}

/// The cache as saved.
fn saved_cache(env: &Env) -> Cache {
    serde_json::from_slice(&std::fs::read(env.data().join("cache.json")).unwrap()).unwrap()
}

/// Someone (`_OWNER`) shares their list "Family" with the account, with one
/// reminder due in an hour.
fn share_family(env: &Env) {
    env.state.shared_with_me(
        "_OWNER",
        vec![
            fake::list("List/FAMILY", "Family", &["REM-BREAD"], "#FF2D55"),
            fake::reminder(
                "REM-BREAD",
                "List/FAMILY",
                "Bread",
                "",
                Some(now_ms() + 60 * MINUTE),
                now_ms(),
            ),
        ],
    );
}

#[test]
fn a_list_shared_with_the_account_syncs_and_has_a_file() {
    let env = start();
    share_family(&env);
    let out = env.json(&["sync"]);
    assert_eq!(out["lists"], 3, "{out}");
    assert_eq!(out["shared_lists"], 1, "{out}");
    let cache = saved_cache(&env);
    let family = cache.list("List/FAMILY").expect("the shared list is cached");
    assert_eq!(family.owner.as_deref(), Some("_OWNER"));
    let bread = &cache.reminders["Reminder/REM-BREAD"];
    assert_eq!(
        (bread.title.as_str(), bread.owner.as_deref()),
        ("Bread", Some("_OWNER"))
    );
    // The account's own lists stay its own.
    assert!(cache.list("List/LIST-GROCERIES").unwrap().owner.is_none());
    // Read from the owner's zone in the shared database.
    let zones: Vec<Value> = env
        .sent("shared/changes/zone")
        .iter()
        .map(|b| b["zones"][0]["zoneID"].clone())
        .collect();
    assert!(!zones.is_empty());
    assert!(
        zones
            .iter()
            .all(|z| z["zoneName"] == "Reminders" && z["ownerRecordName"] == "_OWNER"),
        "{zones:?}"
    );
    // It has a file like any other, its heading saying whose it is.
    let dir = folder(&env);
    assert_eq!(file_names(&dir), ["Family.md", "Groceries.md", "Reminders.md"]);
    let family = std::fs::read_to_string(dir.join("Family.md")).unwrap();
    assert!(
        family.starts_with("# Family (shared with you)\n\n- [ ] Bread"),
        "{family}"
    );
    assert!(env.sent("shared/records/modify").is_empty(), "{:?}", env.ops());
}

/// The zones the shared database's records/modify calls named.
fn shared_writes(env: &Env) -> Vec<Value> {
    env.sent("shared/records/modify")
        .iter()
        .map(|b| b["zoneID"].clone())
        .collect()
}

#[test]
fn a_shared_list_s_file_ticks_adds_and_edits_but_never_deletes() {
    let env = start();
    share_family(&env);
    let dir = folder(&env);
    let path = dir.join("Family.md");
    let text = std::fs::read_to_string(&path).unwrap();

    // A tick and a new line go to the owner's zone.
    std::fs::write(
        &path,
        format!("{}- [ ] Milk\n", text.replace("- [ ] Bread", "- [x] Bread")),
    )
    .unwrap();
    let out = env.background_at(0);
    assert_eq!(out["folder"]["warnings"], json!([]), "{out}");
    assert_eq!(
        (out["folder"]["edited"].clone(), out["folder"]["added"].clone()),
        (json!(1), json!(1))
    );
    let bread = env.state.shared_record("_OWNER", "Reminder/REM-BREAD").unwrap();
    assert_eq!(bread["fields"]["Completed"]["value"], 1, "{bread}");
    let cache = saved_cache(&env);
    let milk = cache.reminders.values().find(|r| r.title == "Milk").expect("added");
    assert_eq!(milk.owner.as_deref(), Some("_OWNER"));
    assert!(env.state.shared_record("_OWNER", &milk.id).is_some());
    assert!(env.state.record(&milk.id).is_none(), "not in the account's own zone");
    let zones = shared_writes(&env);
    assert!(
        !zones.is_empty() && zones.iter().all(|z| z["ownerRecordName"] == "_OWNER"),
        "{zones:?}"
    );
    assert_eq!(modifies(&env), 0, "nothing of it goes to the account's own zone");

    // A removed line deletes nothing of theirs: it is written back.
    let sent = shared_writes(&env).len();
    let text = std::fs::read_to_string(&path).unwrap();
    let without: String = text
        .lines()
        .filter(|l| !l.contains("Milk"))
        .map(|l| format!("{l}\n"))
        .collect();
    assert_ne!(without, text);
    std::fs::write(&path, &without).unwrap();
    let out = env.background_at(60_000);
    let warnings = out["folder"]["warnings"].to_string();
    assert!(
        warnings.contains("not deleted") && warnings.contains("someone else's"),
        "{out}"
    );
    assert_eq!(out["folder"]["deleted"], 0, "{out}");
    assert_eq!(shared_writes(&env).len(), sent, "{:?}", env.ops());
    let milk_record = env.state.shared_record("_OWNER", &milk.id).unwrap();
    assert_ne!(milk_record["fields"]["Deleted"]["value"], 1, "{milk_record}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);

    // A whole file emptied is the same: nothing goes.
    std::fs::write(&path, "").unwrap();
    let out = env.background_at(120_000);
    assert_eq!(out["folder"]["deleted"], 0, "{out}");
    assert_eq!(shared_writes(&env).len(), sent);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
}

/// Whether the account's own record `name` is deleted.
fn deleted(env: &Env, name: &str) -> bool {
    env.state.record(name).unwrap()["fields"]["Deleted"]["value"] == 1
}

#[test]
fn a_line_marked_for_deletion_deletes_its_reminder() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("- [ ] Eggs"), "{text}");
    // Marked: deleted. (Retitled on the way, it would be only like its
    // reminder, and delete nothing: a_marked_line_only_like_a_reminder_deletes_nothing.)
    std::fs::write(&path, text.replace("- [ ] Eggs", "- [-] Eggs")).unwrap();
    let out = env.background_at(0);
    assert_eq!(out["folder"]["warnings"], json!([]), "{out}");
    assert_eq!(
        (out["folder"]["deleted"].clone(), out["folder"]["edited"].clone()),
        (json!(1), json!(0))
    );
    assert!(deleted(&env, "Reminder/REM-EGGS"));
    assert!(!deleted(&env, "Reminder/REM-MILK"));
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(!after.contains("Eggs") && after.contains("Milk"), "{after}");

    // A marked line that is no reminder's adds nothing and deletes nothing.
    let sent = modifies(&env);
    std::fs::write(&path, format!("{after}- [-] Never was\n")).unwrap();
    let out = env.background_at(60_000);
    assert_eq!(
        (out["folder"]["deleted"].clone(), out["folder"]["added"].clone()),
        (json!(0), json!(0))
    );
    assert_eq!(modifies(&env), sent);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), after);
}

#[test]
fn a_line_s_marks_set_priority_and_flag_and_icloud_s_come_back_as_marks() {
    let env = start();
    // Set on an Apple device: shown as marks.
    let mut milk = env.state.record("Reminder/REM-MILK").unwrap();
    milk["fields"]["Priority"]["value"] = json!(5);
    milk["fields"]["Flagged"]["value"] = json!(1);
    env.state.put(milk);
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("- [ ] Milk 🚩 🔼 📅 20"), "{text}");
    assert!(text.contains("- [ ] Eggs\n"), "{text}");

    // Marks on a line there, marks taken off another, and a new line with marks.
    let edited = text
        .replace("- [ ] Milk 🚩 🔼 📅", "- [ ] Milk 🔽 📅")
        .replace("- [ ] Eggs\n", "- [ ] Eggs ⏫ 🚩\n- [ ] Bread 🚩 🔼\n");
    std::fs::write(&path, edited).unwrap();
    let out = env.background_at(0);
    assert_eq!(out["folder"]["warnings"], json!([]), "{out}");
    let field = |name: &str, f: &str| env.state.record(name).unwrap()["fields"][f]["value"].clone();
    assert_eq!(
        (
            field("Reminder/REM-MILK", "Priority"),
            field("Reminder/REM-MILK", "Flagged")
        ),
        (json!(9), json!(0))
    );
    assert_eq!(
        (
            field("Reminder/REM-EGGS", "Priority"),
            field("Reminder/REM-EGGS", "Flagged")
        ),
        (json!(1), json!(1))
    );
    let bread = reminder(&env, "Bread");
    assert_eq!(
        (bread.title.as_str(), bread.priority, bread.flagged),
        ("Bread", 5, true)
    );
    // The titles are untouched by it.
    assert_eq!(reminder(&env, "REM-EGGS").title, "Eggs");
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(
        after.contains("- [ ] Eggs 🚩 ⏫\n") && after.contains("- [ ] Bread 🚩 🔼\n"),
        "{after}"
    );
    assert!(after.contains("- [ ] Milk 🔽 📅 20"), "{after}");
    // In step: nothing more to send.
    let sent = modifies(&env);
    env.background_at(60_000);
    assert_eq!(modifies(&env), sent);
}

#[test]
fn a_new_indented_checkbox_is_a_subtask_of_the_line_above_it() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    // Under a reminder there is, and under a line added in the same edit.
    let edited = format!(
        "{}- [ ] Party\n    - [ ] Cake\n    - [x] Candles\n",
        text.replace("- [ ] Eggs\n", "- [ ] Eggs\n    - [ ] Free range\n")
    );
    std::fs::write(&path, edited).unwrap();
    let out = env.background_at(0);
    assert_eq!(out["folder"]["warnings"], json!([]), "{out}");
    assert_eq!(out["folder"]["added"], 4, "{out}");
    let parent = |title: &str| reminder(&env, title).parent_id;
    assert_eq!(parent("Free range").as_deref(), Some("Reminder/REM-EGGS"));
    let party = reminder(&env, "Party");
    assert_eq!(party.parent_id, None);
    assert_eq!(parent("Cake").as_deref(), Some(party.id.as_str()));
    assert_eq!(parent("Candles").as_deref(), Some(party.id.as_str()));
    assert!(reminder(&env, "Candles").completed);
    // Written back under their parents, and in step.
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(after.contains("- [ ] Eggs\n    - [ ] Free range\n"), "{after}");
    assert!(after.contains("- [ ] Party\n    - [ ] Cake\n"), "{after}");
    let sent = modifies(&env);
    let out = env.background_at(60_000);
    assert_eq!(
        (modifies(&env), out["folder"]["written"].clone()),
        (sent, json!([])),
        "{out}"
    );
}

#[test]
fn a_line_s_tags_are_the_reminder_s_and_icloud_s_tags_and_repeat_come_back() {
    let env = start();
    // A tag and a repeat set on an Apple device.
    let mut milk = env.state.record("Reminder/REM-MILK").unwrap();
    milk["fields"]["HashtagIDs"] = json!({ "type": "STRING_LIST", "value": ["TAG-1", "TAG-2"] });
    env.state.put(milk);
    let reminder_ref =
        json!({ "type": "REFERENCE", "value": { "recordName": "Reminder/REM-MILK", "action": "VALIDATE" } });
    for (id, name) in [("TAG-1", "ZGFpcnk="), ("TAG-2", "dHdvIHdvcmRz")] {
        env.state.put(json!({
            "recordName": format!("Hashtag/{id}"), "recordType": "Hashtag", "recordChangeTag": "t1",
            "fields": { "Name": { "type": "ENCRYPTED_BYTES", "value": name }, "Reminder": reminder_ref },
        }));
    }
    env.state.put(json!({
        "recordName": "RecurrenceRule/RULE-1", "recordType": "RecurrenceRule", "recordChangeTag": "t1",
        "fields": {
            "Frequency": { "type": "INT64", "value": 1 }, "Interval": { "type": "INT64", "value": 1 },
            "Reminder": reminder_ref,
        },
    }));
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    // "two words" cannot be written as a tag: it is left out, and kept.
    assert!(text.contains("- [ ] Milk #dairy 🔁 every week 📅 20"), "{text}");

    // One tag swapped for another, a tag on a line that had none, a new line with two.
    let edited = text
        .replace("- [ ] Milk #dairy 🔁", "- [ ] Milk #cold 🔁")
        .replace("- [ ] Eggs\n", "- [ ] Eggs #dairy\n- [ ] Bread #bakery #fresh\n");
    std::fs::write(&path, edited).unwrap();
    let out = env.background_at(0);
    assert_eq!(out["folder"]["warnings"], json!([]), "{out}");
    let live = |reminder: &str| {
        let mut names: Vec<String> = env
            .state
            .records()
            .into_iter()
            .filter(|r| r["recordType"] == "Hashtag" && r["fields"]["Deleted"]["value"] != 1)
            .filter(|r| r["fields"]["Reminder"]["value"]["recordName"] == reminder)
            .map(|r| r["fields"]["Name"]["value"].as_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    };
    // "cold" made, "dairy" marked deleted, "two words" untouched.
    assert_eq!(live("Reminder/REM-MILK"), ["Y29sZA==", "dHdvIHdvcmRz"]);
    assert_eq!(live("Reminder/REM-EGGS"), ["ZGFpcnk="]);
    let bread = reminder(&env, "Bread");
    assert_eq!(bread.title, "Bread");
    assert_eq!(live(&bread.id), ["YmFrZXJ5", "ZnJlc2g="]);
    // Each reminder names its tags, and only the live ones.
    let ids = |name: &str| {
        env.state.record(name).unwrap()["fields"]["HashtagIDs"]["value"]
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(
        (ids("Reminder/REM-MILK"), ids("Reminder/REM-EGGS"), ids(&bread.id)),
        (2, 1, 2)
    );
    assert_eq!(reminder(&env, "REM-MILK").title, "Milk");
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(after.contains("- [ ] Milk #cold 🔁 every week 📅 20"), "{after}");
    assert!(
        after.contains("- [ ] Eggs #dairy\n") && after.contains("- [ ] Bread #bakery #fresh\n"),
        "{after}"
    );
    // In step: nothing more to send, and a sync brings the same tags back.
    let sent = modifies(&env);
    let out = env.background_at(60_000);
    assert_eq!(
        (modifies(&env), out["folder"]["written"].clone()),
        (sent, json!([])),
        "{out}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), after);
}

#[test]
fn a_list_s_sections_are_headings_and_a_line_stays_in_the_section_icloud_has_it_in() {
    let env = start();
    let hex = |v: Value| v.to_string().bytes().map(|b| format!("{b:02x}")).collect::<String>();
    let asset = |v: Value, sum: &str| {
        json!({ "type": "ASSETID", "value": {
            "fileChecksum": sum,
            "downloadURL": format!("https://cvws.icloud-content.com/fake/asset/{}", hex(v)),
        } })
    };
    let mut list = env.state.record("List/LIST-GROCERIES").unwrap();
    list["fields"]["SectionIDsOrderingAsData"] = asset(
        json!({ "orderedIdentifiers": ["SEC-FRIDGE", "SEC-GONE", "SEC-EMPTY"], "minimumSupportedVersion": 20230430 }),
        "order-1",
    );
    list["fields"]["MembershipsOfRemindersInSectionsAsData"] = asset(
        json!({ "minimumSupportedVersion": 20230430, "memberships": [
            { "memberID": "REM-MILK", "groupID": "SEC-FRIDGE", "modifiedOn": 810022299.5 },
            { "memberID": "REM-EGGS", "modifiedOn": 810022214.6 },
        ] }),
        "members-1",
    );
    env.state.put(list);
    for (id, name) in [("SEC-FRIDGE", "Fridge"), ("SEC-EMPTY", "Later")] {
        env.state.put(json!({
            "recordName": format!("ListSection/{id}"), "recordType": "ListSection", "recordChangeTag": "t1",
            "fields": { "DisplayName": { "type": "STRING", "value": name } },
        }));
    }
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    // The ones in no section first; a section with nothing in it has no heading.
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(&lines[..4], ["# Groceries", "", "- [ ] Eggs", ""], "{text}");
    assert_eq!(lines[4], "## Fridge", "{text}");
    assert!(lines[6].starts_with("- [ ] Milk 📅 "), "{text}");
    assert!(!text.contains("Later"), "{text}");

    // A tick under a heading is the reminder's; a line moved out of its
    // section, and a new one written under the heading, are in none.
    let milk = lines[6];
    let edited = format!(
        "# Groceries\n\n{}\n    Oat, 2 cartons\n- [x] Eggs\n\n## Fridge\n\n- [ ] Butter\n",
        milk
    );
    std::fs::write(&path, edited).unwrap();
    let out = env.background_at(0);
    assert_eq!(out["folder"]["warnings"], json!([]), "{out}");
    assert!(reminder(&env, "REM-EGGS").completed);
    assert_eq!(reminder(&env, "Butter").title, "Butter");
    assert_eq!(all_titles(&env, "Groceries").len(), 3);
    // The list's record is as it was: sections are not written.
    let list = env.state.record("List/LIST-GROCERIES").unwrap();
    assert_eq!(
        list["fields"]["MembershipsOfRemindersInSectionsAsData"]["value"]["fileChecksum"],
        "members-1"
    );
    let after = std::fs::read_to_string(&path).unwrap();
    let at = |what: &str| after.find(what).unwrap_or_else(|| panic!("{what}: {after}"));
    assert!(
        at("- [ ] Butter") < at("## Fridge") && at("## Fridge") < at("- [ ] Milk"),
        "{after}"
    );
    // In step, and the assets are not downloaded again while they are the same.
    let sent = modifies(&env);
    let out = env.background_at(60_000);
    assert_eq!(
        (modifies(&env), out["folder"]["written"].clone()),
        (sent, json!([])),
        "{out}"
    );
}

#[test]
fn marked_lines_delete_however_many_where_removed_ones_would_be_put_back() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    let more: String = (1..=6).map(|n| format!("- [ ] Thing {n}\n")).collect();
    std::fs::write(&path, format!("{text}{more}")).unwrap();
    env.background_at(0);
    let full = std::fs::read_to_string(&path).unwrap();
    // All six gone from the file: most of the list, so none is deleted.
    let without: String = full
        .lines()
        .filter(|l| !l.contains("Thing"))
        .map(|l| format!("{l}\n"))
        .collect();
    std::fs::write(&path, &without).unwrap();
    let out = env.background_at(60_000);
    assert_eq!(out["folder"]["deleted"], 0, "{out}");
    assert_eq!(out["folder"]["restored"][0]["kept"], 6, "{out}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), full);
    // All six marked: asked for, so all six go.
    std::fs::write(&path, full.replace("- [ ] Thing", "- [-] Thing")).unwrap();
    let out = env.background_at(120_000);
    assert_eq!(out["folder"]["deleted"], 6, "{out}");
    assert_eq!(out["folder"]["restored"], json!([]), "{out}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), without);
}

#[test]
fn a_marked_line_deletes_a_reminder_of_a_shared_list() {
    let env = start();
    share_family(&env);
    let dir = folder(&env);
    let path = dir.join("Family.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("- [ ] Bread", "- [-] Bread")).unwrap();
    let out = env.background_at(0);
    assert_eq!(out["folder"]["warnings"], json!([]), "{out}");
    assert_eq!(out["folder"]["deleted"], 1, "{out}");
    let bread = env.state.shared_record("_OWNER", "Reminder/REM-BREAD").unwrap();
    assert_eq!(bread["fields"]["Deleted"]["value"], 1, "{bread}");
    assert_eq!(modifies(&env), 0, "in the owner's zone, not the account's own");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "# Family (shared with you)\n");
}

#[test]
fn a_marked_line_only_like_a_reminder_deletes_nothing() {
    let env = start();
    share_family(&env);
    let dir = folder(&env);
    let path = dir.join("Family.md");
    let text = std::fs::read_to_string(&path).unwrap();
    // "Bread" is the one reminder; the marked line is only like it.
    std::fs::write(&path, text.replace("- [ ] Bread", "- [-] Bread rolls")).unwrap();
    let out = env.background_at(0);
    assert_eq!(out["folder"]["deleted"], 0, "{out}");
    assert!(
        out["folder"]["warnings"]
            .to_string()
            .contains(r#"1 line was marked `- [-]` but nothing was deleted"#),
        "{out}"
    );
    let bread = env.state.shared_record("_OWNER", "Reminder/REM-BREAD").unwrap();
    assert!(
        bread["fields"].get("Deleted").is_none_or(|d| d["value"] != 1),
        "{bread}"
    );
    assert_eq!(shared_writes(&env), Vec::<Value>::new(), "nothing written to iCloud");
    // The line is back as iCloud has it.
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn a_shared_list_s_file_removed_or_renamed_changes_nothing_of_the_list() {
    let env = start();
    share_family(&env);
    let dir = folder(&env);
    let text = std::fs::read_to_string(dir.join("Family.md")).unwrap();

    // Renamed: the list is its owner's to rename, so the file goes back.
    std::fs::rename(dir.join("Family.md"), dir.join("Kin.md")).unwrap();
    settle(&dir.join("Kin.md"));
    let out = env.background_at(0);
    assert!(
        out["folder"]["warnings"].to_string().contains("was not renamed"),
        "{out}"
    );
    assert_eq!(out["folder"]["lists_renamed"], json!([]), "{out}");
    assert_eq!(out["folder"]["lists_created"], json!([]), "{out}");
    assert_eq!(file_names(&dir), ["Family.md", "Groceries.md", "Reminders.md"]);

    // Removed: only its owner deletes it, so the file is written back,
    // however long it stays gone.
    std::fs::remove_file(dir.join("Family.md")).unwrap();
    for at in [60_000, 180_000, 300_000] {
        let out = env.background_at(at);
        assert!(
            out["folder"]["lists_kept"][0]["why"]
                .as_str()
                .unwrap()
                .contains("someone else's"),
            "{out}"
        );
        assert_eq!(std::fs::read_to_string(dir.join("Family.md")).unwrap(), text);
        std::fs::remove_file(dir.join("Family.md")).unwrap();
    }
    assert!(shared_writes(&env).is_empty(), "{:?}", env.ops());
    assert_eq!(modifies(&env), 0);
    assert!(env.state.shared_record("_OWNER", "List/FAMILY").is_some());
}

#[test]
fn a_list_shared_view_only_takes_nothing_from_its_file() {
    let env = start();
    share_family(&env);
    env.state.view_only("_OWNER");
    let dir = folder(&env);
    let path = dir.join("Family.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        format!("{}- [ ] Milk\n", text.replace("- [ ] Bread", "- [x] Bread")),
    )
    .unwrap();
    let out = env.background_at(0);
    assert!(out["folder"]["warnings"].to_string().contains("to view only"), "{out}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let bread = env.state.shared_record("_OWNER", "Reminder/REM-BREAD").unwrap();
    assert_eq!(bread["fields"]["Completed"]["value"], 0, "{bread}");
    // Said once: the file is as iCloud has it again.
    let out = env.background_at(60_000);
    assert_eq!(out["folder"]["warnings"], json!([]), "{out}");
}

#[test]
fn a_shared_list_syncs_from_its_own_token_and_goes_when_unshared() {
    let env = start();
    share_family(&env);
    env.json(&["sync"]);
    // A reminder added by its owner comes in, asked for from the zone's token.
    env.state.shared_with_me(
        "_OWNER",
        vec![fake::reminder("REM-JAM", "List/FAMILY", "Jam", "", None, now_ms())],
    );
    let out = env.json(&["sync"]);
    assert_eq!(out["full"], false, "{out}");
    let asked = env.sent("shared/changes/zone");
    assert!(
        asked
            .iter()
            .any(|b| b["zones"][0]["desiredRecordTypes"][0] == "Reminder" && b["zones"][0]["syncToken"].is_string()),
        "{asked:?}"
    );
    let cache = saved_cache(&env);
    assert_eq!(cache.reminders["Reminder/REM-JAM"].owner.as_deref(), Some("_OWNER"));
    assert!(cache.shared_zones["_OWNER"].sync_token.is_some());
    // The account's own full fetch does not take the shared reminders with it.
    assert_eq!(env.json(&["sync", "--full"])["shared_lists"], 1);
    assert!(saved_cache(&env).reminders.contains_key("Reminder/REM-JAM"));
    // Unshared: its list and reminders go, and the account's own stay.
    env.state.unshared("_OWNER");
    let out = env.json(&["sync"]);
    assert_eq!(
        (out["lists"].clone(), out["shared_lists"].clone()),
        (json!(2), json!(0))
    );
    let cache = saved_cache(&env);
    assert!(cache.list("List/FAMILY").is_none());
    assert!(cache.reminders.values().all(|r| r.owner.is_none()));
    assert!(cache.shared_zones.is_empty());
    assert!(cache.reminders.contains_key("Reminder/REM-MILK"));
}

#[test]
fn a_shared_zone_unshared_between_listing_and_reading_is_dropped_not_failed() {
    let env = start();
    share_family(&env);
    // Listed by changes/database, then ZONE_NOT_FOUND when read.
    env.state.listed_but_gone("_GONE");
    let out = env.json(&["sync"]);
    assert_eq!(out["shared_lists"], 1, "{out}");
    assert!(out.get("warning").is_none(), "{out}");
    assert!(
        env.sent("shared/changes/zone")
            .iter()
            .any(|b| b["zones"][0]["zoneID"]["ownerRecordName"] == "_GONE")
    );
    assert_eq!(saved_cache(&env).shared_zones.keys().collect::<Vec<_>>(), ["_OWNER"]);
}

#[test]
fn shared_lists_that_cannot_be_read_keep_what_was_cached_and_say_so() {
    let env = start();
    share_family(&env);
    env.json(&["sync"]);
    // The shared database fails; the account's own reminders still sync.
    *env.state.shared_fails.lock().unwrap() = true;
    env.state.put(fake::reminder(
        "REM-TEA",
        "List/LIST-GROCERIES",
        "Tea",
        "",
        None,
        now_ms(),
    ));
    let out = env.json(&["sync"]);
    assert!(
        out["warning"]
            .as_str()
            .is_some_and(|w| w.contains("lists shared with you were not synced")),
        "{out}"
    );
    assert_eq!(out["shared_lists"], 1, "{out}");
    let cache = saved_cache(&env);
    assert!(cache.reminders.contains_key("Reminder/REM-TEA"));
    assert_eq!(cache.reminders["Reminder/REM-BREAD"].owner.as_deref(), Some("_OWNER"));
    assert!(cache.shared_zones.contains_key("_OWNER"));
}

#[test]
fn a_shared_zone_whose_pages_never_end_fails_alone() {
    for (endless, why) in [
        (fake::Endless::NewToken, "gave up after 12 requests"),
        (fake::Endless::SameToken, "without a new syncToken"),
    ] {
        let env = start();
        share_family(&env);
        env.json(&["sync"]);
        let before = env.sent("shared/changes/zone").len();
        *env.state.shared_endless.lock().unwrap() = Some(endless);
        env.state.put(fake::reminder(
            "REM-TEA",
            "List/LIST-GROCERIES",
            "Tea",
            "",
            None,
            now_ms(),
        ));
        let raw = command_at(&env.base, env.dir.path(), &["sync"])
            .env("ICLOUD_REMINDERS_SHARED_REQUESTS", "12")
            .output()
            .unwrap();
        assert_eq!(code(&raw), 0, "{}", stderr(&raw));
        let v = envelope(&raw.stdout);
        assert_eq!(v["ok"], true);
        let out = v["data"].clone();
        let warning = out["warning"].as_str().unwrap_or_default();
        assert!(
            warning.contains("lists shared with you were not synced") && warning.contains(why),
            "{endless:?}: {out}"
        );
        // The account's own reminders are saved; the shared list keeps what was cached.
        let cache = saved_cache(&env);
        assert!(cache.reminders.contains_key("Reminder/REM-TEA"), "{endless:?}");
        assert_eq!(cache.reminders["Reminder/REM-BREAD"].owner.as_deref(), Some("_OWNER"));
        assert!(cache.shared_zones.contains_key("_OWNER"));
        if endless == fake::Endless::NewToken {
            // The listing took one request of the budget, the zone the rest.
            let asked = env.sent("shared/changes/zone").len() - before;
            assert_eq!(asked, 11, "{endless:?}");
        }
    }
}

#[test]
fn a_list_making_a_run_ended_in_is_made_once() {
    for point in ["list-create-pending", "list-created"] {
        let env = start();
        let dir = folder(&env);
        let path = dir.join("Hardware.md");
        std::fs::write(&path, "- [ ] Screws\n").unwrap();
        settle(&path);
        env.background_crashing_at(point);
        let out = env.json(&["background", "--sync"]);
        assert_eq!(out["folder"]["warnings"], json!([]), "{point}: {out}");
        assert_eq!(all_titles(&env, "Hardware"), ["Screws"], "{point}");
        let made = list_writes(&env).iter().filter(|w| w.0 == "create").count();
        assert_eq!(made, 1, "{point}");
        assert_eq!(file_names(&dir), ["Groceries.md", "Hardware.md", "Reminders.md"]);
    }
    // Killed with the list made but its answer not heard: not made again.
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Hardware.md");
    std::fs::write(&path, "- [ ] Screws\n").unwrap();
    settle(&path);
    let mut child = env.background_held_at_write(1);
    child.kill().unwrap();
    child.wait().unwrap();
    env.release_writes();
    env.json(&["background", "--sync"]);
    assert_eq!(list_writes(&env).iter().filter(|w| w.0 == "create").count(), 1);
    assert_eq!(all_titles(&env, "Hardware"), ["Screws"]);
}

#[test]
fn a_list_rename_a_run_ended_in_is_made_once() {
    for point in ["list-rename-pending", "list-renamed"] {
        let env = start();
        let dir = folder(&env);
        std::fs::rename(dir.join("Groceries.md"), dir.join("Food.md")).unwrap();
        settle(&dir.join("Food.md"));
        env.background_crashing_at(point);
        let out = env.json(&["background", "--sync"]);
        assert_eq!(out["folder"]["warnings"], json!([]), "{point}: {out}");
        assert_eq!(file_names(&dir), ["Food.md", "Reminders.md"], "{point}");
        let mut titles = all_titles(&env, "Food");
        titles.sort();
        assert_eq!(titles, ["Eggs", "Milk"], "{point}");
        assert_eq!(list_writes(&env).iter().filter(|w| w.0 == "create").count(), 0);
        let sent = modifies(&env);
        env.json(&["background", "--sync"]);
        assert_eq!(modifies(&env), sent, "{point}");
    }
}

#[test]
fn a_list_deletion_a_run_ended_in_is_finished() {
    for point in ["list-delete-pending", "list-reminder-deleted", "list-deleted"] {
        let env = start();
        let dir = folder(&env);
        std::fs::remove_file(dir.join("Groceries.md")).unwrap();
        env.background_at(0);
        let out = command_at(&env.base, env.dir.path(), &["background", "--sync"])
            .env(icloud_reminders::folder::CLOCK, "60000")
            .env(icloud_reminders::folder::CRASH_AT, point)
            .output()
            .unwrap();
        assert_eq!(code(&out), 86, "never reached {point}: {}", stderr(&out));
        // Finished whatever the file does meanwhile: it is not half done.
        let out = env.background_at(70_000);
        assert_eq!(out["folder"]["warnings"], json!([]), "{point}: {out}");
        assert!(env.list_deleted("List/LIST-GROCERIES"), "{point}");
        for r in ["Reminder/REM-MILK", "Reminder/REM-EGGS"] {
            assert_eq!(
                env.state.record(r).unwrap()["fields"]["Deleted"]["value"],
                1,
                "{point}: {r}"
            );
        }
        assert_eq!(file_names(&dir), ["Reminders.md"], "{point}");
        let said = env.notifications();
        assert!(
            said.iter()
                .any(|n| n.iter().any(|a| a == "Deleted list Groceries and its 2 reminders")),
            "{point}: {said:?}"
        );
    }
}

#[test]
fn a_change_made_elsewhere_meanwhile_is_written_over_once() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Reminders.md");
    // The phone renames it after our last sync: our change tag is stale.
    let mut phone = env.state.record("Reminder/REM-CALL").unwrap();
    phone["fields"]["TitleDocument"]["value"] = json!(icloud_reminders::topotext::encode("Call the dentist at 9"));
    unseen(&env, phone);
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("- [ ] Call the dentist", "- [x] Call the dentist")).unwrap();
    let out = env.json(&["sync"]);
    assert_eq!(out["folder"]["edited"], 1, "{out}");
    // The phone's title survived; one CONFLICT, a lookup, the retry.
    let call = reminder(&env, "REM-CALL");
    assert_eq!((call.title.as_str(), call.completed), ("Call the dentist at 9", true));
    let ops = env.ops();
    assert_eq!(
        ops[ops.len() - 3..],
        ["records/modify", "records/lookup", "records/modify"]
    );

    // The phone already completed it: after the CONFLICT nothing is left
    // to write.
    let path = dir.join("Groceries.md");
    let mut phone = env.state.record("Reminder/REM-EGGS").unwrap();
    phone["fields"]["Completed"]["value"] = json!(1);
    unseen(&env, phone);
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("- [ ] Eggs", "- [x] Eggs")).unwrap();
    env.json(&["sync"]);
    let ops = env.ops();
    assert_eq!(ops[ops.len() - 2..], ["records/modify", "records/lookup"]);
}

#[test]
fn a_reminder_deleted_or_removed_for_good_elsewhere_meanwhile_is_not_written_over() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Reminders.md");
    // The phone deletes it after our last sync: our change tag is stale.
    let mut phone = env.state.record("Reminder/REM-CALL").unwrap();
    phone["fields"]["Deleted"]["value"] = json!(1);
    unseen(&env, phone);
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("- [ ] Call the dentist", "- [x] Call the dentist")).unwrap();
    let out = env.run(&["sync"]);
    assert_eq!(code(&out), 1, "{}", stderr(&out));
    let warnings = envelope(&out.stdout)["data"]["folder"]["warnings"].clone();
    assert!(
        warnings[0]
            .as_str()
            .unwrap()
            .contains("\"Call the dentist\" has been deleted"),
        "{warnings}"
    );
    // One CONFLICT and a lookup; nothing is written over a deleted reminder.
    let ops = env.ops();
    assert_eq!(ops[ops.len() - 2..], ["records/modify", "records/lookup"]);
    let call = env.state.record("Reminder/REM-CALL").unwrap();
    assert_eq!(call["fields"]["Completed"]["value"], 0);
    // The next sync takes its line out.
    env.json(&["sync"]);
    assert!(!std::fs::read_to_string(&path).unwrap().contains("Call the dentist"));

    // Recently Deleted emptied on the phone: CloudKit has no such record
    // any more, and removing its line is done.
    env.state.purge("Reminder/REM-PASSPORT");
    let text = std::fs::read_to_string(&path).unwrap();
    let kept: String = text
        .lines()
        .filter(|l| !l.contains("Renew passport") && !l.contains("Photos first"))
        .map(|l| format!("{l}\n"))
        .collect();
    std::fs::write(&path, kept).unwrap();
    let out = env.json(&["sync"]);
    assert_eq!(out["folder"]["warnings"], json!([]), "{out}");
    assert!(cached_titles(&env).iter().all(|t| t != "Renew passport"));
}

#[test]
fn sync_pages_and_recovers_from_an_expired_token() {
    let env = start();
    *env.state.page.lock().unwrap() = 1;
    let out = env.json(&["sync"]);
    assert_eq!(
        (&out["lists"], &out["reminders"], &out["changed"], &out["full"]),
        (&json!(2), &json!(5), &json!(5), &json!(true))
    );
    assert!(env.ops().len() >= 7, "one page per record: {:?}", env.ops());

    let out = env.json(&["sync"]);
    assert_eq!(out["changed"], 0);
    assert_eq!(out["full"], false);

    // A token the server no longer knows, or can't read: everything again.
    let cache = env.data().join("cache.json");
    for token in ["stale", "garbled"] {
        let mut c: Value = serde_json::from_slice(&std::fs::read(&cache).unwrap()).unwrap();
        c["sync_token"] = json!(token);
        std::fs::write(&cache, c.to_string()).unwrap();
        assert_eq!(env.json(&["sync"])["full"], true, "{token}");
    }
    assert_eq!(env.json(&["sync", "--full"])["reminders"], 5);
}

#[test]
fn an_unreadable_reminder_is_skipped_kept_and_named() {
    let env = start();
    env.json(&["sync"]);
    // A phone writes a title this version can't decode, and renames another.
    let mut bad = env.state.record("Reminder/REM-CALL").unwrap();
    bad["fields"]["TitleDocument"]["value"] = json!("bm90IHpsaWI=");
    env.state.put(bad);
    let mut eggs = env.state.record("Reminder/REM-EGGS").unwrap();
    eggs["fields"]["TitleDocument"]["value"] = json!(icloud_reminders::topotext::encode("A dozen eggs"));
    env.state.put(eggs);

    // A delta, then a full fetch, which drops whatever it lacks: either way
    // the good change lands and the bad reminder stays as last synced.
    for args in [&["sync"][..], &["sync", "--full"]] {
        let out = env.run(args);
        assert_eq!(code(&out), 0, "{args:?}: {}", stderr(&out));
        let report = envelope(&out.stdout)["data"].clone();
        assert_eq!(report["reminders"], 5, "{args:?}");
        let warning = report["warning"].as_str().unwrap();
        assert!(warning.contains("Reminder/REM-CALL: TitleDocument"), "{warning}");
        assert!(stderr(&out).contains("Reminder/REM-CALL"), "{}", stderr(&out));
        let cached = cached_titles(&env);
        assert!(
            cached.contains(&"Call the dentist".into()) && cached.contains(&"A dozen eggs".into()),
            "{cached:?}"
        );
    }
    // The token stayed put, so a plain sync fetches the bad record again.
    assert!(env.json(&["sync"])["warning"].is_string());
    assert!(env.sent("records/modify").is_empty());
}

#[test]
fn signed_out_or_offline_sync_fails_with_its_code_and_leaves_the_files() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap() + "- [ ] Bread\n";
    std::fs::write(&path, &text).unwrap();
    *env.state.signed_out.lock().unwrap() = true;
    let (exit, err) = env.fails(&["sync"]);
    assert_eq!((exit, &err["code"]), (1, &json!("sign_in_required")), "{err}");
    assert!(err["hint"].as_str().unwrap().contains("icloud auth sign-in"), "{err}");
    let out = env.run(&["sync", "--styled"]);
    assert_eq!((code(&out), stdout(&out).as_str()), (1, ""));
    let err = stderr(&out);
    assert!(
        err.starts_with("error: sign in to iCloud required") && err.contains("hint: run `icloud auth sign-in`"),
        "{err}"
    );
    *env.state.signed_out.lock().unwrap() = false;
    // Nothing listens on port 9.
    let out = run_at("http://127.0.0.1:9", env.dir.path(), &["sync"]);
    let err = &failure(&out)["error"];
    assert_eq!(err["code"], "offline");
    assert!(err["hint"].is_string(), "{err}");
    // The edit waits in the file, and the next sync that works sends it.
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    assert_eq!(env.creates(), 0);
    assert_eq!(env.json(&["sync"])["folder"]["added"], 1);
}

#[test]
fn ids_only_count_and_quiet() {
    let env = start();
    let quiet: Value = serde_json::from_str(&env.ok(&["sync", "--quiet"])).unwrap();
    assert_eq!(quiet["changed"], 5);
    // The phone renames one: sync counts what changed since the last one.
    let mut call = env.state.record("Reminder/REM-CALL").unwrap();
    call["fields"]["TitleDocument"]["value"] = json!(icloud_reminders::topotext::encode("Call the dentist at 9"));
    env.state.put(call);
    assert_eq!(env.ok(&["sync", "--count"]).trim(), "1");
    assert_eq!(env.ok(&["background", "--count"]).trim(), "0");
    assert_eq!(env.ok(&["background", "--sync", "--ids-only"]), "");
}

#[test]
fn background_notifies_once_when_due() {
    let env = start();
    // Installed before signing in: that run syncs nothing, so it can't mark
    // the backlog; the first synced run after sign-in does.
    *env.state.signed_out.lock().unwrap() = true;
    assert_eq!(env.json(&["background"])["synced"], false);
    *env.state.signed_out.lock().unwrap() = false;
    // First synced run: Milk (due a minute ago) is the backlog, marked silently.
    let out = env.json(&["background", "--sync"]);
    assert_eq!(out["synced"], true);
    assert_eq!(out["notified"], json!([]));
    assert!(env.notifications().is_empty());

    // The phone adds one due right now, set ahead of time.
    let now = now_ms();
    env.state.put(fake::reminder(
        "REM-NOW",
        "List/LIST-GROCERIES",
        "Bread",
        "",
        Some(now - 5_000),
        now - 10 * MINUTE,
    ));
    let out = env.json(&["background"]);
    assert_eq!(out["synced"], false, "synced a moment ago");
    let out = env.json(&["background", "--sync"]);
    assert_eq!(out["notified"], json!([{"id": "REM-NOW", "title": "Bread"}]));
    let shown = env.notifications();
    assert_eq!(shown.len(), 1);
    let args = &shown[0];
    assert_eq!(args[..6], ["--app-name", "Reminders", "-g", "󰢌", "-u", "normal"]);
    assert_eq!(args[6], "Bread");
    assert!(args[7].starts_with("Groceries · "), "{args:?}");
    // A click opens the window through the one command on PATH.
    assert_eq!(args[8..], ["--exec", "icloud", "reminders", "open"]);

    // Once.
    assert_eq!(env.json(&["background", "--sync"])["notified"], json!([]));
    assert_eq!(env.notifications().len(), 1);
    // As the timer runs it: text, and nothing when there is nothing to say.
    assert_eq!(env.ok(&["background", "--styled"]), "");
}

/// The timer leaves the bar widget its line each minute: how many open
/// reminders are due by the end of today and the first titles, in a file
/// that is the owner's alone. Only the timer's own run does, on the default
/// data directory: one named with `--data-dir` says nothing to the bar.
#[test]
fn background_leaves_the_bar_widget_its_line() {
    use std::os::unix::fs::PermissionsExt;
    let env = start();
    let now = now_ms();
    env.state.put(fake::reminder(
        "REM-NOW",
        "List/LIST-GROCERIES",
        "Bread\n<b>and</b> butter",
        "a note the bar never sees",
        Some(now - 5_000),
        now - 10 * MINUTE,
    ));
    env.json(&["background", "--sync"]);
    let line = env.dir.path().join("run/icloud/reminders.json");
    assert!(!line.exists(), "--data-dir is not the timer's run");

    let out = env.as_the_timer(&["background", "--sync", "--json"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = std::fs::read_to_string(&line).unwrap();
    let said: Value = serde_json::from_str(&text).unwrap();
    let mut keys: Vec<&str> = said.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["at", "due", "items", "open", "titles"]);
    assert_eq!(
        said["titles"].as_array().unwrap().len(),
        said["items"].as_array().unwrap().len()
    );
    let items = said["items"].as_array().unwrap();
    // One line each, markup left as the text it is for the widget to show plain, and each with the id
    // `open`, `done` and `undone` take.
    assert!(
        items.contains(&json!({"id": "REM-NOW", "title": "Bread <b>and</b> butter"})),
        "{items:?}"
    );
    assert!(items.contains(&json!({"id": "REM-MILK", "title": "Milk"})), "{items:?}");
    assert!(
        items.len() <= 5 && said["due"].as_u64().unwrap() >= items.len() as u64,
        "{said}"
    );
    // Every open reminder, dated or not: the four seeded ones that are open, and this one.
    let open = env.as_the_timer(&["list", "--count"]);
    assert_eq!(said["open"].to_string(), stdout(&open).trim(), "{said}");
    assert!(said["open"].as_u64().unwrap() > said["due"].as_u64().unwrap(), "{said}");
    assert!(!text.contains("a note the bar never sees"), "{text}");
    assert_eq!(std::fs::metadata(&line).unwrap().permissions().mode() & 0o777, 0o600);

    // Ticked off from the card: the line is left again at once, without it, and comes back with `undone`.
    let named = |line: &Path| -> Vec<String> {
        let said: Value = serde_json::from_str(&std::fs::read_to_string(line).unwrap()).unwrap();
        said["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let due = said["due"].as_u64().unwrap();
    let out = env.as_the_timer(&["edit", "REM-MILK", "--done", "--quiet"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(!named(&line).contains(&"REM-MILK".to_owned()));
    let after: Value = serde_json::from_str(&std::fs::read_to_string(&line).unwrap()).unwrap();
    assert_eq!(after["due"], due - 1);
    assert_eq!(after["open"], said["open"].as_u64().unwrap() - 1);
    let out = env.as_the_timer(&["edit", "REM-MILK", "--undone", "--quiet"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(named(&line).contains(&"REM-MILK".to_owned()));

    // An idle background tick leaves reminders.json and notified.json untouched (same inode = no atomic rewrite).
    use std::os::unix::fs::MetadataExt;
    let notified_path = env.dir.path().join("xdg/icloud-reminders/notified.json");
    let line_ino = std::fs::metadata(&line).unwrap().ino();
    let notified_ino = std::fs::metadata(&notified_path).unwrap().ino();
    let out = env.as_the_timer(&["background", "--styled"]);
    assert_eq!((code(&out), out.stdout.is_empty()), (0, true), "{}", stderr(&out));
    assert_eq!(
        std::fs::metadata(&line).unwrap().ino(),
        line_ino,
        "idle tick must not rewrite unchanged reminders.json"
    );
    assert_eq!(
        std::fs::metadata(&notified_path).unwrap().ino(),
        notified_ino,
        "idle tick must not fsync unchanged notified.json"
    );
}

impl Env {
    /// A run on the default data directory, as the timer's: the one that speaks for the bar widget.
    fn as_the_timer(&self, args: &[&str]) -> Output {
        let tmp = self.dir.path();
        std::process::Command::new(env!("CARGO_BIN_EXE_icloud"))
            .arg("reminders")
            .args(args)
            .env("ICLOUD_SESSION_MOCK", "1")
            .env("ICLOUD_SESSION_MOCK_URL", &self.base)
            .env("HOME", tmp.join("home"))
            .env("XDG_DATA_HOME", tmp.join("xdg"))
            .env("XDG_RUNTIME_DIR", tmp.join("run"))
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus")
            .env("TZ", "UTC")
            .env("PATH", tmp.join("bin"))
            .env_remove("OMARCHY_PATH")
            .env_remove("GHOST_SOURCES")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    }
}

#[test]
fn background_without_a_session_still_notifies_from_the_cache() {
    let env = start();
    env.json(&["background"]);
    let now = now_ms();
    env.state.put(fake::reminder(
        "REM-NOW",
        "List/LIST-REMINDERS",
        "Stretch",
        "",
        Some(now - 5_000),
        now - 10 * MINUTE,
    ));
    env.json(&["sync"]);
    *env.state.signed_out.lock().unwrap() = true;
    let out = env.json(&["background", "--sync"]);
    assert_eq!(out["synced"], false);
    assert!(out["sync_error"].as_str().unwrap().contains("sign in"), "{out}");
    assert_eq!(out["notified"][0]["title"], "Stretch");
    // A failed attempt counts: the next minute does not try again.
    let out = env.json(&["background"]);
    assert_eq!(
        (out["synced"].clone(), out["sync_error"].clone()),
        (json!(false), Value::Null)
    );
}

#[test]
fn usage_is_coded() {
    let env = start();
    for args in [
        &["frobnicate"][..],
        &["lists"],
        &["add"],
        &["edit", "REM-MILK"],
        &["sync", "--bogus"],
        &["list", "--done", "--include-done"],
        &["list", "--due-before", "someday"],
        &["show"],
    ] {
        let (exit, err) = env.fails(args);
        assert_eq!((exit, &err["code"]), (1, &json!("usage")), "{args:?}: {err}");
        // Text mode: clap's message on stderr, the same exit code.
        let out = env.run(&[args, &["--styled"][..]].concat());
        assert_eq!((code(&out), stdout(&out).as_str()), (1, ""), "{args:?}");
        assert!(!stderr(&out).is_empty(), "{args:?}");
    }
    let (_, err) = env.fails(&["frobnicate"]);
    assert!(
        err["hint"].as_str().unwrap().starts_with("Try: icloud reminders <")
            && err["hint"].as_str().unwrap().contains("run `icloud reminders --help`"),
        "{err}"
    );
    assert!(env.sent("records/modify").is_empty());
}

/// `icloud reminders open` (the desktop entry's Exec) becomes the window's
/// binary, the one `$ICLOUD_REMINDERS_APP` names here, with no arguments,
/// in the same process; without one it fails as every command does.
#[test]
fn open_runs_the_app() {
    let env = start();
    let app = env.dir.path().join("icloud-reminders-app");
    let marker = env.dir.path().join("ran");
    write_script(
        &app,
        &format!("#!/bin/sh\necho \"$#\" > '{}'\nexit 7\n", marker.display()),
    );
    let out = command_at(&env.base, env.dir.path(), &["open"])
        .env("ICLOUD_REMINDERS_APP", &app)
        .output()
        .unwrap();
    assert_eq!(code(&out), 7, "{}", stderr(&out));
    assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), "0");

    let gone = env.dir.path().join("nowhere/icloud-reminders-app");
    let out = command_at(&env.base, env.dir.path(), &["open", "--json"])
        .env("ICLOUD_REMINDERS_APP", &gone)
        .output()
        .unwrap();
    let err = failure(&out);
    assert_eq!(err["error"]["code"], "error");
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cannot open the app"),
        "{err}"
    );
    assert!(env.ops().is_empty(), "open talked to iCloud: {:?}", env.ops());
}

/// Help and the version need no display: the command line loads no GTK, and
/// lists `open` among its commands.
#[test]
fn help_and_version_work_without_a_display() {
    let env = start();
    let out = command_at(&env.base, env.dir.path(), &["--help"])
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .unwrap();
    assert_eq!(code(&out), 0, "--help: {}", stderr(&out));
    let help = stdout(&out);
    assert!(
        help.lines().any(|l| l.trim_start().starts_with("open ")),
        "open is not listed:\n{help}"
    );
}

/// The folder of a test, written by a first background run:
/// `<home>/Documents/Reminders`.
fn folder(env: &Env) -> PathBuf {
    env.json(&["background", "--sync"]);
    env.dir.path().join("home/Documents/Reminders")
}

fn modifies(env: &Env) -> usize {
    env.sent("records/modify").len()
}

#[test]
fn the_timer_writes_one_checklist_per_list() {
    let env = start();
    let dir = folder(&env);
    let groceries = std::fs::read_to_string(dir.join("Groceries.md")).unwrap();
    let lines: Vec<&str> = groceries.lines().collect();
    assert_eq!(lines[0], "# Groceries");
    assert!(lines[2].starts_with("- [ ] Milk 📅 20"), "{groceries}");
    assert_eq!(lines[3], "    Oat, 2 cartons");
    assert_eq!(lines[4], "- [ ] Eggs");
    let reminders = std::fs::read_to_string(dir.join("Reminders.md")).unwrap();
    assert!(reminders.contains("- [ ] Call the dentist 📅 "), "{reminders}");
    // Completed in the last week: still listed, after the open ones.
    let last = reminders.trim_end().lines().last().unwrap();
    assert!(last.starts_with("- [x] Buy paint ✅ 20"), "{reminders}");
    assert_eq!(modifies(&env), 0);
}

#[test]
fn a_file_s_changes_reach_icloud_once_and_come_back() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    // On the phone: tick Eggs, add a line as plain text, another with a date.
    let edited = text.replace("- [ ] Eggs", "- [x] Eggs") + "Bread\n- [ ] Butter 📅 2030-01-02 09:30\n    Salted\n";
    std::fs::write(&path, edited).unwrap();

    let out = env.json(&["background"]);
    assert_eq!(out["synced"], true, "a changed file syncs at once");
    assert_eq!(out["folder"]["added"], 2);
    assert_eq!(out["folder"]["edited"], 1);
    assert_eq!(out["folder"]["deleted"], 0);
    let eggs = env.state.record("Reminder/REM-EGGS").unwrap();
    assert_eq!(eggs["fields"]["Completed"]["value"], 1);
    let butter = reminder(&env, "butter");
    assert_eq!(butter.notes, "Salted");
    assert_eq!(butter.due.unwrap().date().to_string(), "2030-01-02");
    assert_eq!(butter.list_id, "List/LIST-GROCERIES");
    // Written back as this program writes it.
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(after.contains("- [ ] Bread\n"), "{after}");
    assert!(
        after.contains("- [ ] Butter 📅 2030-01-02 09:30\n    Salted\n"),
        "{after}"
    );
    let last = after.trim_end().lines().last().unwrap();
    assert!(last.starts_with("- [x] Eggs ✅ 20"), "{after}");

    // Nothing left to send: no further writes, and nothing said.
    let sent = modifies(&env);
    let out = env.json(&["background", "--sync"]);
    assert_eq!(modifies(&env), sent);
    assert_eq!(out["folder"]["written"], json!([]));
    assert_eq!(
        all_titles(&env, "Groceries").iter().filter(|t| *t == "Bread").count(),
        1
    );
}

#[test]
fn icloud_s_changes_reach_the_file_and_a_removed_line_deletes() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    // The iPhone adds one and retitles another.
    env.state.put(fake::reminder(
        "REM-TEA",
        "List/LIST-GROCERIES",
        "Tea",
        "",
        None,
        now_ms(),
    ));
    let mut eggs = env.state.record("Reminder/REM-EGGS").unwrap();
    eggs["fields"]["TitleDocument"]["value"] = json!(icloud_reminders::topotext::encode("Eggs, a dozen"));
    env.state.put(eggs);
    env.json(&["background", "--sync"]);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("- [ ] Tea\n") && text.contains("- [ ] Eggs, a dozen\n"),
        "{text}"
    );

    // A line removed in the file is deleted, the Apple way: Deleted = 1.
    let sent = modifies(&env);
    std::fs::write(&path, text.replace("- [ ] Tea\n", "")).unwrap();
    let out = env.json(&["background"]);
    assert_eq!(out["folder"]["deleted"], 1);
    assert_eq!(modifies(&env), sent + 1);
    let tea = env.state.record("Reminder/REM-TEA").unwrap();
    assert_eq!(tea["fields"]["Deleted"]["value"], 1);
    assert!(!all_titles(&env, "Groceries").contains(&"Tea".to_owned()));
    // A light rewrite is an edit of the same reminder, not a new one.
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("Eggs, a dozen", "Eggs, two dozen")).unwrap();
    let out = env.json(&["background"]);
    assert_eq!(
        (out["folder"]["edited"].as_i64(), out["folder"]["added"].as_i64()),
        (Some(1), Some(0))
    );
    assert_eq!(reminder(&env, "REM-EGGS").title, "Eggs, two dozen");
}

#[test]
fn a_gutted_file_deletes_nothing_and_is_put_back() {
    let env = start();
    for n in 0..6 {
        env.state.put(fake::reminder(
            &format!("REM-EXTRA-{n}"),
            "List/LIST-GROCERIES",
            &format!("Extra number {n}"),
            "",
            None,
            now_ms(),
        ));
    }
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let whole = std::fs::read_to_string(&path).unwrap();
    assert_eq!(all_titles(&env, "Groceries").len(), 8);
    // A sync gone wrong leaves only the heading, and one new line.
    std::fs::write(&path, "# Groceries\n\n- [ ] Bread\n").unwrap();
    let out = env.json(&["background"]);
    assert_eq!(out["folder"]["restored"][0]["file"], "Groceries.md");
    assert_eq!(out["folder"]["restored"][0]["kept"], 8);
    assert_eq!(out["folder"]["deleted"], 0);
    assert_eq!(out["folder"]["added"], 1, "the rest of the file still counts");
    assert_eq!(all_titles(&env, "Groceries").len(), 9);
    let back = std::fs::read_to_string(&path).unwrap();
    assert!(
        back.starts_with(whole.trim_end()) && back.contains("- [ ] Bread"),
        "{back}"
    );
    let said = env.notifications();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].iter().any(|a| a.contains("Groceries.md restored")), "{said:?}");
    // Put back, so there is nothing more to say or send.
    let sent = modifies(&env);
    env.json(&["background", "--sync"]);
    assert_eq!((env.notifications().len(), modifies(&env)), (1, sent));
}

#[test]
fn a_conflict_copy_ticks_and_adds_and_is_removed() {
    let env = start();
    let dir = folder(&env);
    // Syncthing's copy of an older file: Milk ticked there, one new line,
    // and Eggs missing, which must not delete it.
    let copy = dir.join("Groceries.sync-conflict-20261114-093000-ABCDEFG.md");
    std::fs::write(&copy, "# Groceries\n\n- [x] Milk\n- [ ] Butter\n").unwrap();
    let out = env.json(&["background"]);
    assert_eq!(
        (out["folder"]["added"].as_i64(), out["folder"]["edited"].as_i64()),
        (Some(1), Some(1))
    );
    assert_eq!(out["folder"]["deleted"], 0);
    assert!(!copy.exists());
    let titles = all_titles(&env, "Groceries");
    assert!(
        titles.contains(&"Eggs".to_owned()) && titles.contains(&"Butter".to_owned()),
        "{titles:?}"
    );
    let milk = env.state.record("Reminder/REM-MILK").unwrap();
    assert_eq!(milk["fields"]["Completed"]["value"], 1);
}

#[test]
fn a_change_made_offline_waits_and_is_sent_once() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text + "- [ ] Bread\n").unwrap();
    *env.state.signed_out.lock().unwrap() = true;
    let out = env.json(&["background"]);
    assert_eq!(out["synced"], false);
    assert_eq!(out["folder"], Value::Null, "the file waits for a sync");
    assert!(std::fs::read_to_string(&path).unwrap().contains("- [ ] Bread"));
    *env.state.signed_out.lock().unwrap() = false;
    let out = env.json(&["background", "--sync"]);
    assert_eq!(out["folder"]["added"], 1);
    env.json(&["background", "--sync"]);
    assert_eq!(
        all_titles(&env, "Groceries").iter().filter(|t| *t == "Bread").count(),
        1
    );
}

#[test]
fn a_file_found_already_there_only_adds_what_is_new() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    // As on a computer that never wrote this folder: no state, but a file
    // with a line iCloud lacks and without one it has; iCloud gained one.
    std::fs::remove_file(env.data().join("folder.json")).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    // It is also older than iCloud on Milk: no notes, another title, ticked.
    assert!(
        text.contains("- [ ] Milk ") && text.contains("    Oat, 2 cartons\n"),
        "{text}"
    );
    let stale = text
        .replace("- [ ] Eggs\n", "")
        .replace("    Oat, 2 cartons\n", "")
        .replace("- [ ] Milk ", "- [x] Milk, 1 l ");
    std::fs::write(&path, stale + "- [ ] Bread\n").unwrap();
    env.state.put(fake::reminder(
        "REM-TEA",
        "List/LIST-GROCERIES",
        "Tea",
        "",
        None,
        now_ms(),
    ));
    let out = env.json(&["background", "--sync"]);
    assert_eq!(
        (out["folder"]["added"].as_i64(), out["folder"]["deleted"].as_i64()),
        (Some(1), Some(0))
    );
    assert_eq!(
        out["folder"]["edited"], 0,
        "what iCloud has is not changed from such a file"
    );
    let mut titles = all_titles(&env, "Groceries");
    titles.sort();
    assert_eq!(titles, ["Bread", "Eggs", "Milk", "Tea"]);
    let milk = reminder(&env, "REM-MILK");
    assert_eq!((milk.notes.as_str(), milk.completed), ("Oat, 2 cartons", false));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("- [ ] Eggs\n") && text.contains("- [ ] Tea\n"), "{text}");
}

fn file_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        // the marker that keeps Omacloud out while iCloud has the folder
        .filter(|n| n != icloud_app::leave::MARKER)
        .collect();
    names.sort();
    names
}

#[test]
fn a_renamed_list_takes_its_conflict_copies_along() {
    let env = start();
    let dir = folder(&env);
    std::fs::write(
        dir.join("Groceries.sync-conflict-20261114-093000-ABCDEFG.md"),
        "# Groceries\n\n- [ ] Butter\n",
    )
    .unwrap();
    let mut list = env.state.record("List/LIST-GROCERIES").unwrap();
    list["fields"]["Name"]["value"] = json!("Food");
    env.state.put(list);
    let out = env.json(&["background"]);
    assert_eq!(out["folder"]["added"], 1, "{out}");
    assert_eq!(file_names(&dir), ["Food.md", "Reminders.md"]);
    assert!(all_titles(&env, "Food").contains(&"Butter".to_owned()));
}

#[test]
fn a_file_left_by_a_deleted_list_is_not_taken_by_a_new_list_of_that_name() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    // A line added to the file, and the list deleted on the phone: the file
    // has something that was never sent, so it stays.
    let text = std::fs::read_to_string(&path).unwrap() + "- [ ] Bread\n";
    std::fs::write(&path, &text).unwrap();
    let mut list = env.state.record("List/LIST-GROCERIES").unwrap();
    list["fields"]["Deleted"]["value"] = json!(1);
    env.state.put(list.clone());
    let out = env.json(&["background", "--sync"]);
    let warnings = out["folder"]["warnings"].as_array().unwrap();
    assert!(
        warnings.len() == 1 && warnings[0].as_str().unwrap().starts_with("Groceries.md: "),
        "{out}"
    );
    // Said once.
    assert_eq!(env.json(&["background", "--sync"])["folder"]["warnings"], json!([]));

    // Another list of that name is made: it gets a file of its own.
    list["recordName"] = json!("List/LIST-NEW");
    list["fields"]["Deleted"]["value"] = json!(0);
    list["fields"]["ReminderIDs"]["value"] = json!("[]");
    env.state.put(list);
    let out = env.json(&["background", "--sync"]);
    assert_eq!(out["folder"]["added"], 0, "{out}");
    assert_eq!(modifies(&env), 0);
    assert_eq!(file_names(&dir), ["Groceries 2.md", "Groceries.md", "Reminders.md"]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    assert_eq!(
        std::fs::read_to_string(dir.join("Groceries 2.md")).unwrap(),
        "# Groceries\n"
    );
    // Once the leftover is removed, the list's file takes the name.
    std::fs::remove_file(&path).unwrap();
    env.json(&["background", "--sync"]);
    assert_eq!(file_names(&dir), ["Groceries.md", "Reminders.md"]);
}

#[test]
fn a_conflict_copy_left_beside_a_deleted_list_s_file_is_not_read_by_a_new_list_once_the_file_is_removed() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.clone() + "- [ ] Bread\n").unwrap();
    let copy = "Groceries.sync-conflict-20261114-093000-ABCDEFG.md";
    std::fs::write(dir.join(copy), text + "- [ ] Paprika\n").unwrap();
    let mut list = delete_groceries(&env);
    let out = env.json(&["background", "--sync"]);
    assert_eq!(out["folder"]["warnings"].as_array().unwrap().len(), 1, "{out}");
    assert_eq!(file_names(&dir), ["Groceries.md", copy, "Reminders.md"]);
    // The leftover file is removed by hand, and a list of that name made:
    // the copy beside it is the deleted list's, not the new one's.
    std::fs::remove_file(&path).unwrap();
    list["recordName"] = json!("List/LIST-NEW");
    list["fields"]["Deleted"]["value"] = json!(0);
    list["fields"]["ReminderIDs"]["value"] = json!("[]");
    env.state.put(list);
    let out = env.json(&["background", "--sync"]);
    assert_eq!(out["folder"]["added"], 0, "{out}");
    assert_eq!(file_names(&dir), ["Groceries 2.md", copy, "Reminders.md"]);
    std::fs::remove_file(dir.join(copy)).unwrap();
    env.json(&["background", "--sync"]);
    assert_eq!(file_names(&dir), ["Groceries.md", "Reminders.md"]);
}

fn count(titles: &[String], title: &str) -> usize {
    titles.iter().filter(|t| *t == title).count()
}

#[test]
fn a_run_killed_between_writes_does_not_add_twice() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text + "- [ ] Bread\n- [x] Butter 📅 2030-01-02 09:30\n    Salted\n",
    )
    .unwrap();
    // Bread is added; Butter reaches iCloud, and the run is killed before it
    // hears so.
    let mut child = env.background_held_at_write(2);
    child.kill().unwrap();
    child.wait().unwrap();
    env.release_writes();
    assert_eq!(env.creates(), 2);

    let out = env.json(&["background"]);
    assert_eq!(out["folder"]["added"], 0, "{out}");
    assert_eq!(env.creates(), 2, "neither is made again");
    let titles = all_titles(&env, "Groceries");
    assert_eq!(
        (count(&titles, "Bread"), count(&titles, "Butter")),
        (1, 1),
        "{titles:?}"
    );
    // What was left of the line is done: the tick.
    let butter = reminder(&env, "butter");
    assert_eq!((butter.completed, butter.notes.as_str()), (true, "Salted"));
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(
        after.contains("- [ ] Bread\n") && after.contains("- [x] Butter 📅 2030-01-02 09:30 ✅ 20"),
        "{after}"
    );

    // A second line of a title is a second reminder all the same.
    std::fs::write(&path, after + "- [ ] Bread\n").unwrap();
    assert_eq!(env.json(&["background"])["folder"]["added"], 1);
    assert_eq!(count(&all_titles(&env, "Groceries"), "Bread"), 2);
}

#[test]
fn what_a_conflict_copy_added_is_not_deleted_by_a_file_that_never_held_it() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    let copy = dir.join("Groceries.sync-conflict-20261114-093000-ABCDEFG.md");
    std::fs::write(&copy, "# Groceries\n\n- [x] Eggs\n- [ ] Butter\n").unwrap();
    // While the copy's lines are sent, the phone's next edit of the file
    // arrives: the run leaves the file to the next one.
    let mut child = env.background_held_at_write(2);
    let edited = text + "- [ ] Tea\n";
    std::fs::write(&path, &edited).unwrap();
    env.release_writes();
    assert!(child.wait().unwrap().success());
    assert!(!copy.exists());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);

    let sent = modifies(&env);
    let out = env.json(&["background"]);
    assert_eq!(out["folder"]["deleted"], 0, "{out}");
    assert_eq!(
        (out["folder"]["added"].as_i64(), out["folder"]["edited"].as_i64()),
        (Some(1), Some(0)),
        "{out}"
    );
    assert_eq!(modifies(&env), sent + 1, "Tea alone");
    let titles = all_titles(&env, "Groceries");
    assert_eq!((count(&titles, "Butter"), count(&titles, "Tea")), (1, 1), "{titles:?}");
    assert!(reminder(&env, "REM-EGGS").completed, "the copy's tick stays");
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(
        after.contains("- [ ] Butter\n") && after.contains("- [ ] Tea\n"),
        "{after}"
    );
}

#[test]
fn a_list_that_keeps_failing_does_not_sync_every_minute() {
    let env = start();
    let dir = folder(&env);
    // A conflict copy that cannot be read.
    std::fs::create_dir(dir.join("Groceries.sync-conflict-20261114-093000-ABCDEFG.md")).unwrap();
    let out = env.json(&["background"]);
    assert_eq!(out["synced"], true);
    assert_eq!(out["folder"]["warnings"].as_array().unwrap().len(), 1, "{out}");
    // Nothing changed since: it waits for the next sync, and the other
    // lists' files are still kept.
    let out = env.json(&["background"]);
    assert_eq!(
        (&out["synced"], &out["folder"]["warnings"]),
        (&json!(false), &json!([])),
        "{out}"
    );
    let out = env.json(&["background", "--sync"]);
    assert_eq!(
        out["folder"]["warnings"].as_array().unwrap().len(),
        1,
        "tried again after a sync"
    );
    assert_eq!(env.json(&["background"])["synced"], false);
    // A change to its file is sent at once all the same.
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text + "- [ ] Bread\n").unwrap();
    let out = env.json(&["background"]);
    assert_eq!(
        (&out["synced"], &out["folder"]["added"]),
        (&json!(true), &json!(1)),
        "{out}"
    );
}

#[test]
fn a_run_killed_after_writing_a_file_does_not_read_it_as_the_file_s_edits() {
    let env = start();
    let dir = folder(&env);
    // The phone renames Milk; the Reminders file gets a line. Groceries.md
    // is written first, then the run is killed during Reminders' write,
    // before anything recorded the new Groceries.md.
    let mut milk = env.state.record("Reminder/REM-MILK").unwrap();
    milk["fields"]["TitleDocument"]["value"] = json!(icloud_reminders::topotext::encode("Coffee beans"));
    env.state.put(milk);
    let path = dir.join("Reminders.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text + "- [ ] Stretch\n").unwrap();
    let mut child = env.background_held_at_write(1);
    child.kill().unwrap();
    child.wait().unwrap();
    env.release_writes();
    assert!(
        std::fs::read_to_string(dir.join("Groceries.md"))
            .unwrap()
            .contains("Coffee beans")
    );

    let out = env.json(&["background"]);
    assert_eq!(
        (out["folder"]["added"].as_i64(), out["folder"]["deleted"].as_i64()),
        (Some(0), Some(0)),
        "{out}"
    );
    let milk = env.state.record("Reminder/REM-MILK").unwrap();
    assert_eq!(milk["fields"]["Deleted"]["value"], 0);
    assert_eq!(env.creates(), 1, "Stretch alone");
    assert_eq!(count(&all_titles(&env, "Groceries"), "Coffee beans"), 1);
}

impl Env {
    /// `background --sync`, ended at a folder crash point (`folder::CRASH_AT`).
    fn background_crashing_at(&self, point: &str) {
        let out = command_at(&self.base, self.dir.path(), &["background", "--sync"])
            .env(icloud_reminders::folder::CRASH_AT, point)
            .output()
            .unwrap();
        assert_eq!(code(&out), 86, "never reached {point}: {}", stderr(&out));
    }
}

#[test]
fn a_file_edited_after_a_run_ended_before_its_write_landed_is_read_against_what_it_last_held() {
    // Seed 1874 of the model, which failed only when the reminders' random
    // IDs fell in one order: two "Tea", the second completed.
    let env = start();
    let now = now_ms();
    env.state.put(fake::reminder(
        "REM-TEA-2",
        "List/LIST-GROCERIES",
        "Tea",
        "",
        None,
        now - MINUTE,
    ));
    let mut done = fake::reminder("REM-TEA-1", "List/LIST-GROCERIES", "Tea", "", None, now - MINUTE);
    done["fields"]["Completed"]["value"] = json!(1);
    done["fields"]["CompletionDate"] = json!({ "type": "TIMESTAMP", "value": now - MINUTE });
    env.state.put(done);
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("- [ ] Tea\n") && text.contains("- [x] Tea ✅ 20"),
        "{text}"
    );
    // Reopened in iCloud; the run writing that ends before its rename.
    let mut tea = env.state.record("Reminder/REM-TEA-1").unwrap();
    tea["fields"]["Completed"]["value"] = json!(0);
    tea["fields"]["CompletionDate"]["value"] = Value::Null;
    env.state.put(tea);
    env.background_crashing_at("tmp-written");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let tmp = dir.join(".syncthing.Groceries.md.icloud-reminders.tmp");
    // The file as it was, with its two Tea lines swapped: read against what
    // it held, not against the write that never landed (to which it would
    // be one tick, of whichever Tea came first).
    let swapped = text
        .replace("- [ ] Tea\n", "OPEN\n")
        .replace("- [x] Tea\n", "- [ ] Tea\n")
        .replace("OPEN\n", "- [x] Tea\n");
    std::fs::write(&path, swapped).unwrap();
    env.json(&["background", "--sync"]);
    let completed = |id: &str| env.state.record(id).unwrap()["fields"]["Completed"]["value"] == json!(1);
    assert!(completed("Reminder/REM-TEA-2") && !completed("Reminder/REM-TEA-1"));
    assert!(!tmp.exists());
}

#[test]
fn a_run_ended_between_writing_a_file_and_recording_it_adds_and_deletes_nothing() {
    let env = start();
    let dir = folder(&env);
    // The phone renames Milk; Groceries.md is written with it, and the run
    // ends before folder.json says so.
    let mut milk = env.state.record("Reminder/REM-MILK").unwrap();
    milk["fields"]["TitleDocument"]["value"] = json!(icloud_reminders::topotext::encode("Coffee beans"));
    env.state.put(milk);
    env.background_crashing_at("file-written");
    assert!(
        std::fs::read_to_string(dir.join("Groceries.md"))
            .unwrap()
            .contains("Coffee beans")
    );

    let out = env.json(&["background"]);
    assert_eq!(
        (out["folder"]["added"].as_i64(), out["folder"]["deleted"].as_i64()),
        (Some(0), Some(0)),
        "{out}"
    );
    assert_eq!(env.creates(), 0);
    let milk = env.state.record("Reminder/REM-MILK").unwrap();
    assert_eq!(milk["fields"]["Deleted"]["value"], 0);
}

#[test]
fn a_write_that_landed_is_not_undone_by_syncthing_s_own_temp_file_and_that_is_left() {
    let env = start();
    let dir = folder(&env);
    let mut milk = env.state.record("Reminder/REM-MILK").unwrap();
    milk["fields"]["TitleDocument"]["value"] = json!(icloud_reminders::topotext::encode("Coffee beans"));
    env.state.put(milk);
    env.background_crashing_at("file-written");
    // Syncthing starts a download of the file: an empty temp file of its
    // own, with the write already in.
    let syncthing = dir.join(".syncthing.Groceries.md.tmp");
    std::fs::write(&syncthing, "").unwrap();

    let out = env.json(&["background"]);
    assert_eq!(
        (out["folder"]["added"].as_i64(), out["folder"]["deleted"].as_i64()),
        (Some(0), Some(0)),
        "{out}"
    );
    assert_eq!(env.creates(), 0);
    let milk = env.state.record("Reminder/REM-MILK").unwrap();
    assert_eq!(milk["fields"]["Deleted"]["value"], 0);
    assert!(syncthing.exists());
}

#[test]
fn a_run_ended_between_renaming_a_file_and_recording_it_keeps_the_file_and_its_edits() {
    let env = start();
    let dir = folder(&env);
    // Groceries becomes Food while its file has a tick not yet sent; the
    // file is renamed, and the run ends before folder.json says so.
    let mut list = env.state.record("List/LIST-GROCERIES").unwrap();
    list["fields"]["Name"]["value"] = json!("Food");
    env.state.put(list);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("- [ ] Eggs", "- [x] Eggs")).unwrap();
    env.background_crashing_at("renamed");
    assert_eq!(file_names(&dir), ["Food.md", "Reminders.md"]);

    env.json(&["background", "--sync"]);
    let eggs = env.state.record("Reminder/REM-EGGS").unwrap();
    assert_eq!(eggs["fields"]["Completed"]["value"], 1);
    assert_eq!(file_names(&dir), ["Food.md", "Reminders.md"]);
    let food = std::fs::read_to_string(dir.join("Food.md")).unwrap();
    assert!(food.starts_with("# Food\n") && food.contains("- [x] Eggs"), "{food}");
}

#[test]
fn a_renamed_list_s_file_keeps_its_new_name_after_a_run_killed_later() {
    let env = start();
    let dir = folder(&env);
    // Groceries becomes Food, and its run fails (a conflict copy that cannot
    // be read); the run is then killed during Reminders' write.
    std::fs::create_dir(dir.join("Groceries.sync-conflict-20261114-093000-ABCDEFG.md")).unwrap();
    let mut list = env.state.record("List/LIST-GROCERIES").unwrap();
    list["fields"]["Name"]["value"] = json!("Food");
    env.state.put(list);
    let path = dir.join("Reminders.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text + "- [ ] Stretch\n").unwrap();
    let mut child = env.background_held_at_write(1);
    child.kill().unwrap();
    child.wait().unwrap();
    env.release_writes();

    env.json(&["background", "--sync"]);
    assert_eq!(
        file_names(&dir),
        [
            "Food.md",
            "Food.sync-conflict-20261114-093000-ABCDEFG.md",
            "Reminders.md"
        ]
    );
}

#[test]
fn a_conflict_copy_does_not_tick_again_what_the_file_unticked() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Reminders.md");
    let text = std::fs::read_to_string(&path).unwrap();
    // The copy is the file as it was; the file reopens Buy paint.
    std::fs::write(dir.join("Reminders.sync-conflict-20261114-093000-ABCDEFG.md"), &text).unwrap();
    std::fs::write(&path, text.replace("- [x] Buy paint", "- [ ] Buy paint")).unwrap();
    let out = env.json(&["background"]);
    assert_eq!(out["folder"]["edited"], 1, "{out}");
    assert!(!reminder(&env, "REM-PAINT").completed);
}

#[test]
fn a_gutted_file_s_run_killed_after_its_adds_still_deletes_nothing() {
    let env = start();
    for n in 0..4 {
        env.state.put(fake::reminder(
            &format!("REM-EXTRA-{n}"),
            "List/LIST-GROCERIES",
            &format!("Extra number {n}"),
            "",
            None,
            now_ms(),
        ));
    }
    let dir = folder(&env);
    // A file from elsewhere: none of the six lines, eight of its own.
    let fruit = [
        "Apples", "Bananas", "Cherries", "Dates", "Plums", "Grapes", "Kiwis", "Lemons",
    ];
    let lines: String = fruit.iter().map(|f| format!("- [ ] {f}\n")).collect();
    std::fs::write(dir.join("Groceries.md"), format!("# Groceries\n\n{lines}")).unwrap();
    // Killed once the last of them is in iCloud, before it hears so.
    let mut child = env.background_held_at_write(8);
    child.kill().unwrap();
    child.wait().unwrap();
    env.release_writes();

    let out = env.json(&["background"]);
    assert_eq!(out["folder"]["deleted"], 0, "{out}");
    let titles = all_titles(&env, "Groceries");
    assert_eq!(titles.len(), 14, "{titles:?}");
    assert_eq!(env.creates(), 8);
}

#[test]
fn a_line_and_a_reminder_of_one_title_added_on_each_side_are_two() {
    let env = start();
    let dir = folder(&env);
    // Within a minute, the phone adds Bread in iCloud and a line of it in
    // the file: two reminders asked for, two kept.
    env.state.put(fake::reminder(
        "REM-BREAD",
        "List/LIST-GROCERIES",
        "Bread",
        "",
        None,
        now_ms(),
    ));
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text + "- [ ] Bread\n").unwrap();
    let out = env.json(&["background"]);
    assert_eq!(out["folder"]["added"], 1, "{out}");
    assert_eq!(count(&all_titles(&env, "Groceries"), "Bread"), 2);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap().matches("- [ ] Bread\n").count(),
        2
    );
}

#[test]
fn a_line_whose_add_never_reached_icloud_is_sent_again_once() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text + "- [ ] Bread\n").unwrap();
    // As a run killed before its add was sent leaves it: recorded, not made.
    let state_path = env.data().join("folder.json");
    let mut state: Value = serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap();
    state["lists"]["List/LIST-GROCERIES"]["pending"] =
        json!([{"uuid": "NEVER-SENT", "done": false, "title": "Bread", "due": null, "notes": ""}]);
    std::fs::write(&state_path, state.to_string()).unwrap();

    let out = env.json(&["background"]);
    assert_eq!(out["folder"]["added"], 1, "{out}");
    assert_eq!(count(&all_titles(&env, "Groceries"), "Bread"), 1);
    assert!(env.state.record("Reminder/NEVER-SENT").is_none());
    let state: Value = serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap();
    assert_eq!(state["lists"]["List/LIST-GROCERIES"]["pending"], json!([]));
}

#[test]
fn a_deleted_list_s_conflict_copies_go_with_its_file_or_stay_with_it() {
    // Nothing unsent in the file: it goes, and its copy with it, said.
    let env = start();
    let dir = folder(&env);
    let copy = "Groceries.sync-conflict-20261114-093000-ABCDEFG.md";
    std::fs::write(dir.join(copy), "# Groceries\n\n- [x] Milk\n").unwrap();
    let mut list = env.state.record("List/LIST-GROCERIES").unwrap();
    list["fields"]["Deleted"]["value"] = json!(1);
    env.state.put(list.clone());
    let out = env.json(&["background", "--sync"]);
    let warnings = out["folder"]["warnings"].as_array().unwrap();
    assert!(
        warnings.len() == 1 && warnings[0].as_str().unwrap().starts_with(&format!("{copy}: ")),
        "{out}"
    );
    assert_eq!(file_names(&dir), ["Reminders.md"]);
    assert_eq!(modifies(&env), 0);

    // A file with changes never sent stays, and its copy beside it.
    let env = start();
    let dir = folder(&env);
    std::fs::write(dir.join(copy), "# Groceries\n\n- [x] Milk\n").unwrap();
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap() + "- [ ] Bread\n";
    std::fs::write(&path, text).unwrap();
    env.state.put(list);
    let out = env.json(&["background", "--sync"]);
    let warnings = out["folder"]["warnings"].as_array().unwrap();
    assert!(
        warnings.len() == 1 && warnings[0].as_str().unwrap().contains(copy),
        "{out}"
    );
    assert_eq!(file_names(&dir), ["Groceries.md", copy, "Reminders.md"]);
}

#[test]
fn a_line_whose_reminder_was_deleted_before_the_run_heard_back_is_not_made_again() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text + "- [ ] Bread\n").unwrap();
    // The add reaches iCloud; the run is killed before it hears so.
    let mut child = env.background_held_at_write(1);
    child.kill().unwrap();
    child.wait().unwrap();
    env.release_writes();
    // Deleted on the phone before the next run.
    let made = env.sent("records/modify")[0]["operations"][0]["record"]["recordName"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut bread = env.state.record(&made).unwrap();
    bread["fields"]["Deleted"] = json!({ "type": "INT64", "value": 1 });
    env.state.put(bread);

    let out = env.json(&["background"]);
    assert_eq!(out["folder"]["added"], 0, "{out}");
    assert_eq!(env.creates(), 1, "not made again");
    assert!(!all_titles(&env, "Groceries").contains(&"Bread".to_owned()));
    assert!(!std::fs::read_to_string(&path).unwrap().contains("Bread"));
}

#[test]
fn a_renamed_list_s_old_file_brought_back_is_read_as_a_conflict_copy() {
    let env = start();
    let dir = folder(&env);
    let old = std::fs::read_to_string(dir.join("Groceries.md")).unwrap();
    let mut list = env.state.record("List/LIST-GROCERIES").unwrap();
    list["fields"]["Name"]["value"] = json!("Food");
    env.state.put(list);
    env.json(&["background", "--sync"]);
    assert_eq!(file_names(&dir), ["Food.md", "Reminders.md"]);
    // The phone had ticked Eggs and added Bread in Groceries.md meanwhile:
    // Syncthing keeps a changed file over its removal, so it comes back.
    let back = old.replace("- [ ] Eggs", "- [x] Eggs") + "- [ ] Bread\n";
    std::fs::write(dir.join("Groceries.md"), back).unwrap();

    let out = env.json(&["background"]);
    assert_eq!(out["synced"], true, "an old name back syncs at once");
    assert_eq!(
        (out["folder"]["added"].as_i64(), out["folder"]["edited"].as_i64()),
        (Some(1), Some(1)),
        "{out}"
    );
    let warnings = out["folder"]["warnings"].as_array().unwrap();
    assert!(
        warnings.len() == 1 && warnings[0].as_str().unwrap().starts_with("Groceries.md: came back"),
        "{out}"
    );
    assert!(reminder(&env, "REM-EGGS").completed);
    assert_eq!(count(&all_titles(&env, "Food"), "Bread"), 1);
    assert_eq!(file_names(&dir), ["Food.md", "Reminders.md"]);
    assert!(
        std::fs::read_to_string(dir.join("Food.md"))
            .unwrap()
            .contains("- [ ] Bread\n")
    );
}

#[test]
fn a_deleted_list_s_file_brought_back_is_left_and_not_taken_by_a_new_list_of_its_name() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let old = std::fs::read_to_string(&path).unwrap();
    let mut list = env.state.record("List/LIST-GROCERIES").unwrap();
    list["fields"]["Deleted"]["value"] = json!(1);
    env.state.put(list.clone());
    env.json(&["background", "--sync"]);
    assert_eq!(file_names(&dir), ["Reminders.md"]);
    // The phone had added a line meanwhile, and Syncthing brings it back.
    let back = old + "- [ ] Bread\n";
    std::fs::write(&path, &back).unwrap();
    let out = env.json(&["background", "--sync"]);
    let warnings = out["folder"]["warnings"].as_array().unwrap();
    assert!(
        warnings.len() == 1 && warnings[0].as_str().unwrap().starts_with("Groceries.md: came back"),
        "{out}"
    );
    assert_eq!(env.json(&["background", "--sync"])["folder"]["warnings"], json!([]));

    // A new list of that name gets a file of its own and takes nothing.
    list["recordName"] = json!("List/LIST-NEW");
    list["fields"]["Deleted"]["value"] = json!(0);
    list["fields"]["ReminderIDs"]["value"] = json!("[]");
    env.state.put(list);
    let out = env.json(&["background", "--sync"]);
    assert_eq!(out["folder"]["added"], 0, "{out}");
    assert_eq!(modifies(&env), 0);
    assert_eq!(file_names(&dir), ["Groceries 2.md", "Groceries.md", "Reminders.md"]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), back);
}

#[test]
fn a_file_line_like_a_conflict_copy_s_new_line_is_another_reminder() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    // One device adds Bread, another Bread rolls: two reminders.
    std::fs::write(
        dir.join("Groceries.sync-conflict-20261114-093000-ABCDEFG.md"),
        text.clone() + "- [ ] Bread\n",
    )
    .unwrap();
    std::fs::write(&path, text + "- [ ] Bread rolls\n").unwrap();
    let out = env.json(&["background"]);
    assert_eq!(
        (out["folder"]["added"].as_i64(), out["folder"]["edited"].as_i64()),
        (Some(2), Some(0)),
        "{out}"
    );
    let titles = all_titles(&env, "Groceries");
    assert_eq!(
        (count(&titles, "Bread"), count(&titles, "Bread rolls")),
        (1, 1),
        "{titles:?}"
    );
}

#[test]
fn a_file_written_by_a_run_ended_before_recording_it_and_then_edited_is_read_against_that_write() {
    let env = start();
    let dir = folder(&env);
    let mut milk = env.state.record("Reminder/REM-MILK").unwrap();
    milk["fields"]["TitleDocument"]["value"] = json!(icloud_reminders::topotext::encode("Coffee beans"));
    env.state.put(milk);
    env.background_crashing_at("file-written");
    // Before the next run, the phone ticks Eggs in the file as written.
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("Coffee beans"), "{text}");
    std::fs::write(&path, text.replace("- [ ] Eggs", "- [x] Eggs")).unwrap();

    let out = env.json(&["background"]);
    assert_eq!(
        (
            out["folder"]["added"].as_i64(),
            out["folder"]["edited"].as_i64(),
            out["folder"]["deleted"].as_i64()
        ),
        (Some(0), Some(1), Some(0)),
        "{out}"
    );
    assert!(reminder(&env, "REM-EGGS").completed);
    let milk = env.state.record("Reminder/REM-MILK").unwrap();
    assert_eq!(milk["fields"]["Deleted"]["value"], 0);
}

#[test]
fn a_file_written_by_a_run_ended_before_recording_it_goes_with_its_deleted_list() {
    let env = start();
    let dir = folder(&env);
    let mut milk = env.state.record("Reminder/REM-MILK").unwrap();
    milk["fields"]["TitleDocument"]["value"] = json!(icloud_reminders::topotext::encode("Coffee beans"));
    env.state.put(milk);
    env.background_crashing_at("file-written");
    assert!(
        std::fs::read_to_string(dir.join("Groceries.md"))
            .unwrap()
            .contains("Coffee beans")
    );
    // The list is deleted before the next run: the file holds nothing that
    // was not written from iCloud, so it goes, unremarked.
    let mut list = env.state.record("List/LIST-GROCERIES").unwrap();
    list["fields"]["Deleted"]["value"] = json!(1);
    env.state.put(list);
    let out = env.json(&["background", "--sync"]);
    assert_eq!(out["folder"]["warnings"], json!([]), "{out}");
    assert_eq!(file_names(&dir), ["Reminders.md"]);
}

#[test]
fn a_list_named_like_a_conflict_copy_is_a_list_of_its_own() {
    let env = start();
    let dir = folder(&env);
    rename_groceries(&env, "Reminders.sync-conflict-draft");
    let out = env.json(&["background", "--sync"]);
    assert_eq!(
        (&out["folder"]["added"], &out["folder"]["warnings"]),
        (&json!(0), &json!([])),
        "{out}"
    );
    assert_eq!(file_names(&dir), ["Reminders.md", "Reminders.sync-conflict-draft.md"]);
    // A line in it goes to its own list.
    let path = dir.join("Reminders.sync-conflict-draft.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text + "- [ ] Paprika\n").unwrap();
    let out = env.json(&["background", "--sync"]);
    assert_eq!(out["folder"]["added"], 1, "{out}");
    assert!(all_titles(&env, "LIST-GROCERIES").contains(&"Paprika".to_owned()));
    assert!(!all_titles(&env, "Reminders").contains(&"Paprika".to_owned()));
}

#[test]
fn a_conflict_copy_of_a_deleted_list_s_file_that_comes_later_is_left_and_not_read_by_a_new_list() {
    // Under the name the file had when the list was deleted, and under one
    // it had before the list was renamed.
    for renamed in [false, true] {
        let env = start();
        let dir = folder(&env);
        if renamed {
            rename_groceries(&env, "Food");
            env.json(&["background", "--sync"]);
            assert_eq!(file_names(&dir), ["Food.md", "Reminders.md"]);
        }
        let mut list = delete_groceries(&env);
        env.json(&["background", "--sync"]);
        assert_eq!(file_names(&dir), ["Reminders.md"], "renamed: {renamed}");
        let copy = "Groceries.sync-conflict-20261114-093000-ABCDEFG.md";
        std::fs::write(dir.join(copy), "# Groceries\n\n- [ ] Milk\n- [ ] Paprika\n").unwrap();
        let out = env.json(&["background", "--sync"]);
        let warnings = out["folder"]["warnings"].as_array().unwrap();
        assert!(
            warnings.len() == 1 && warnings[0].as_str().unwrap().starts_with(&format!("{copy}: ")),
            "renamed: {renamed}: {out}"
        );
        // Said once.
        assert_eq!(env.json(&["background", "--sync"])["folder"]["warnings"], json!([]));
        // A new list of the old name gets a file of its own.
        list["recordName"] = json!("List/LIST-NEW");
        list["fields"]["Name"]["value"] = json!("Groceries");
        list["fields"]["Deleted"]["value"] = json!(0);
        list["fields"]["ReminderIDs"]["value"] = json!("[]");
        env.state.put(list);
        let out = env.json(&["background", "--sync"]);
        assert_eq!(out["folder"]["added"], 0, "renamed: {renamed}: {out}");
        assert_eq!(file_names(&dir), ["Groceries 2.md", copy, "Reminders.md"]);
    }
}

fn rename_groceries(env: &Env, to: &str) {
    let mut list = env.state.record("List/LIST-GROCERIES").unwrap();
    list["fields"]["Name"]["value"] = json!(to);
    env.state.put(list);
}

fn delete_groceries(env: &Env) -> Value {
    let mut list = env.state.record("List/LIST-GROCERIES").unwrap();
    list["fields"]["Deleted"]["value"] = json!(1);
    env.state.put(list.clone());
    list
}

#[test]
fn a_file_renamed_by_a_run_ended_before_recording_it_goes_with_its_deleted_list() {
    let env = start();
    let dir = folder(&env);
    rename_groceries(&env, "Food");
    env.background_crashing_at("renamed");
    assert_eq!(file_names(&dir), ["Food.md", "Reminders.md"]);
    delete_groceries(&env);
    let out = env.json(&["background", "--sync"]);
    assert_eq!(out["folder"]["warnings"], json!([]), "{out}");
    assert_eq!(file_names(&dir), ["Reminders.md"]);
}

#[test]
fn a_rename_a_run_ended_before_making_is_made_by_the_next() {
    let env = start();
    let dir = folder(&env);
    rename_groceries(&env, "Food");
    env.background_crashing_at("rename-pending");
    assert_eq!(file_names(&dir), ["Groceries.md", "Reminders.md"]);
    let out = env.json(&["background", "--sync"]);
    assert_eq!(out["folder"]["warnings"], json!([]), "{out}");
    assert_eq!(modifies(&env), 0);
    assert_eq!(file_names(&dir), ["Food.md", "Reminders.md"]);
    let food = std::fs::read_to_string(dir.join("Food.md")).unwrap();
    assert!(food.starts_with("# Food\n") && food.contains("Eggs"), "{food}");
}

#[test]
fn a_deleted_list_s_old_file_brought_back_is_left_and_not_taken_by_a_new_list_of_its_name() {
    let env = start();
    let dir = folder(&env);
    let old = std::fs::read_to_string(dir.join("Groceries.md")).unwrap();
    rename_groceries(&env, "Food");
    env.json(&["background", "--sync"]);
    let mut list = delete_groceries(&env);
    env.json(&["background", "--sync"]);
    assert_eq!(file_names(&dir), ["Reminders.md"]);
    // The phone had added a line to Groceries.md, and Syncthing brings it back.
    let back = old + "- [ ] Bread\n";
    std::fs::write(dir.join("Groceries.md"), &back).unwrap();
    let out = env.json(&["background", "--sync"]);
    let warnings = out["folder"]["warnings"].as_array().unwrap();
    assert!(
        warnings.len() == 1 && warnings[0].as_str().unwrap().starts_with("Groceries.md: came back"),
        "{out}"
    );
    // A new list of that name takes nothing from it.
    list["recordName"] = json!("List/LIST-NEW");
    list["fields"]["Name"]["value"] = json!("Groceries");
    list["fields"]["Deleted"]["value"] = json!(0);
    list["fields"]["ReminderIDs"]["value"] = json!("[]");
    env.state.put(list);
    let out = env.json(&["background", "--sync"]);
    assert_eq!(out["folder"]["added"], 0, "{out}");
    assert_eq!(file_names(&dir), ["Groceries 2.md", "Groceries.md", "Reminders.md"]);
    assert_eq!(std::fs::read_to_string(dir.join("Groceries.md")).unwrap(), back);
}

#[test]
fn a_write_a_run_ended_before_finishing_leaves_no_temp_file() {
    let env = start();
    let dir = folder(&env);
    let mut milk = env.state.record("Reminder/REM-MILK").unwrap();
    let title = milk["fields"]["TitleDocument"].clone();
    milk["fields"]["TitleDocument"]["value"] = json!(icloud_reminders::topotext::encode("Coffee beans"));
    env.state.put(milk.clone());
    env.background_crashing_at("tmp-written");
    let tmp = dir.join(".syncthing.Groceries.md.icloud-reminders.tmp");
    assert!(tmp.exists());
    // Retitled back on the phone: the next run has nothing to write.
    milk["fields"]["TitleDocument"] = title;
    env.state.put(milk);
    let out = env.json(&["background", "--sync"]);
    assert_eq!(out["folder"]["written"], json!([]), "{out}");
    assert!(!tmp.exists());
}

#[test]
fn a_conflict_copy_s_lines_deleted_in_icloud_do_not_make_a_removal_risky() {
    let env = start();
    let dir = folder(&env);
    // Four lines of a conflict copy were sent and deleted on the phone
    // before the run heard back.
    let path = env.data().join("folder.json");
    let mut state: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    for n in 1..=4 {
        let uuid = format!("GONE-{n}");
        let mut r = fake::reminder(
            &uuid,
            "List/LIST-GROCERIES",
            &format!("Copy line {n}"),
            "",
            None,
            now_ms(),
        );
        r["fields"]["Deleted"] = json!({ "type": "INT64", "value": 1 });
        env.state.put(r);
        state["lists"]["List/LIST-GROCERIES"]["pending"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "uuid": uuid, "done": false, "title": format!("Copy line {n}"), "due": null, "notes": "", "copy": true }));
    }
    std::fs::write(&path, state.to_string()).unwrap();
    // One line removed from the file: not most of the list.
    let file = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("- [ ] Eggs\n", "")).unwrap();
    let out = env.json(&["background", "--sync"]);
    assert_eq!(out["folder"]["restored"], json!([]), "{out}");
    assert_eq!(out["folder"]["deleted"], 1, "{out}");
    assert_eq!(
        env.state.record("Reminder/REM-EGGS").unwrap()["fields"]["Deleted"]["value"],
        1
    );
}

#[test]
fn a_write_a_run_ended_before_finishing_leaves_no_temp_file_after_its_list_is_renamed_or_deleted() {
    for deleted in [false, true] {
        let env = start();
        let dir = folder(&env);
        let mut milk = env.state.record("Reminder/REM-MILK").unwrap();
        milk["fields"]["TitleDocument"]["value"] = json!(icloud_reminders::topotext::encode("Coffee beans"));
        env.state.put(milk);
        env.background_crashing_at("tmp-written");
        assert!(dir.join(".syncthing.Groceries.md.icloud-reminders.tmp").exists());
        if deleted {
            delete_groceries(&env);
        } else {
            rename_groceries(&env, "Food");
        }
        env.json(&["background", "--sync"]);
        let want: &[&str] = if deleted {
            &["Reminders.md"]
        } else {
            &["Food.md", "Reminders.md"]
        };
        assert_eq!(file_names(&dir), want, "deleted: {deleted}");
    }
}

#[test]
fn a_deleted_list_s_file_that_cannot_be_removed_is_left_and_the_run_goes_on() {
    use std::os::unix::fs::PermissionsExt;
    let env = start();
    let dir = folder(&env);
    delete_groceries(&env);
    // The other list's file gets a line; the folder cannot be changed.
    let path = dir.join("Reminders.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text + "- [ ] Stretch\n").unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let out = env.json(&["background", "--sync"]);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(out["folder"]["added"], 1, "the other list's line is sent: {out}");
    let warnings = out["folder"]["warnings"].as_array().unwrap();
    // The other list's own write back fails too, as a warning of its own.
    assert!(
        warnings.len() == 2
            && warnings[1].as_str().unwrap().starts_with("Reminders.md: ")
            && warnings[0]
                .as_str()
                .unwrap()
                .starts_with("Groceries.md: its list is gone from iCloud, and the file could not be removed"),
        "{out}"
    );
    assert_eq!(file_names(&dir), ["Groceries.md", "Reminders.md"]);
    // Said once, and a new list of that name gets a file of its own.
    assert_eq!(env.json(&["background", "--sync"])["folder"]["warnings"], json!([]));
    let mut list = env.state.record("List/LIST-GROCERIES").unwrap();
    list["recordName"] = json!("List/LIST-NEW");
    list["fields"]["Deleted"]["value"] = json!(0);
    list["fields"]["ReminderIDs"]["value"] = json!("[]");
    env.state.put(list);
    let out = env.json(&["background", "--sync"]);
    assert_eq!(out["folder"]["added"], 0, "{out}");
    assert_eq!(file_names(&dir), ["Groceries 2.md", "Groceries.md", "Reminders.md"]);
}

#[test]
fn a_deleted_list_s_conflict_copy_that_cannot_be_removed_is_left_and_not_read_by_a_new_list() {
    let env = start();
    let dir = folder(&env);
    // A directory of a copy's name, with something in it: not removable.
    let copy = "Groceries.sync-conflict-20261114-093000-ABCDEFG.md";
    std::fs::create_dir(dir.join(copy)).unwrap();
    std::fs::write(dir.join(copy).join("x"), "").unwrap();
    let mut list = delete_groceries(&env);
    let out = env.json(&["background", "--sync"]);
    let warnings = out["folder"]["warnings"].as_array().unwrap();
    assert!(
        warnings.len() == 1 && warnings[0].as_str().unwrap().starts_with(&format!("{copy}: ")),
        "{out}"
    );
    assert_eq!(file_names(&dir), [copy, "Reminders.md"]);
    // A new list of that name would read it as its own copy: it gets
    // another name while the copy is there.
    list["recordName"] = json!("List/LIST-NEW");
    list["fields"]["Deleted"]["value"] = json!(0);
    list["fields"]["ReminderIDs"]["value"] = json!("[]");
    env.state.put(list);
    let out = env.json(&["background", "--sync"]);
    assert_eq!(out["folder"]["warnings"], json!([]), "{out}");
    assert_eq!(file_names(&dir), ["Groceries 2.md", copy, "Reminders.md"]);
    std::fs::remove_dir_all(dir.join(copy)).unwrap();
    env.json(&["background", "--sync"]);
    assert_eq!(file_names(&dir), ["Groceries.md", "Reminders.md"]);
}

/// A stand-in `omacloud` in the test's `bin`: `status` answers as set up
/// and syncing `synced` (folders of the test's home), anything else is
/// logged to `omacloud.log` and succeeds. Shell builtins only: the test's
/// `PATH` is its `bin` alone.
fn fake_omacloud(env: &Env, synced: &[&str]) -> PathBuf {
    let home = env.dir.path().join("home");
    let folders: Vec<Value> = synced
        .iter()
        .map(|n| json!({"name": n, "path": home.join(n)}))
        .collect();
    let status = json!({"ok": true, "data": {"set_up": true, "folder": home, "folders": {"synced": folders}}});
    let bin = env.dir.path().join("bin/omacloud");
    let log = env.dir.path().join("omacloud.log");
    write_script(
        &bin,
        &format!(
            "#!/bin/sh\nif [ \"$1\" = status ]; then printf '%s\\n' '{status}'; exit 0; fi\nprintf '%s\\n' \"$*\" >> '{}'\nprintf '%s\\n' '{{\"ok\":true,\"data\":null,\"summary\":\"synced\"}}'\n",
            log.display()
        ),
    );
    bin
}

impl Env {
    fn run_with(&self, args: &[&str], vars: &[(&str, &str)]) -> Output {
        let mut c = command_at(&self.base, self.dir.path(), args);
        for (k, v) in vars {
            c.env(k, v);
        }
        c.output().unwrap()
    }

    fn left_file(&self) -> PathBuf {
        self.data().join("left-icloud.json")
    }
}

/// `watch` says what fell due to a pipe: from the cache, and from the files
/// once the reminders left iCloud. It shows no notification and saves nothing.
#[test]
fn watch_prints_a_line_for_a_reminder_that_fell_due() {
    let env = start();
    let dir = folder(&env);
    let now = now_ms();
    env.state.put(fake::reminder(
        "REM-NOW",
        "List/LIST-GROCERIES",
        "Bread",
        "",
        Some(now - 5_000),
        now - 10 * MINUTE,
    ));
    env.json(&["sync"]);
    let notified = std::fs::read(env.data().join("notified.json")).ok();
    let lines = |args: &[&str]| -> Vec<Value> {
        let out = env.run(args);
        assert_eq!(code(&out), 0, "{args:?}: {}", stderr(&out));
        stdout(&out).lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    };
    // A reader that starts now is told nothing of what is already due.
    assert!(lines(&["watch", "--max-polls", "1"]).is_empty());
    let since = (now - 30_000).to_string();
    let said = lines(&["watch", "--since", &since, "--max-polls", "1"]);
    assert_eq!(said.len(), 1, "{said:?}");
    let line = &said[0];
    assert_eq!(
        (&line["source"], &line["title"], &line["from"], &line["at"]),
        (
            &json!("reminders"),
            &json!("Bread"),
            &json!("Groceries"),
            &json!(now - 5_000)
        )
    );
    assert!(line["id"].as_str().unwrap().starts_with("Reminder/REM-NOW|"), "{line}");
    assert!(line["text"].as_str().unwrap().starts_with("Bread · due "), "{line}");
    // To the pipe alone, and the timer's record of what it notified is untouched.
    assert!(env.notifications().is_empty());
    assert_eq!(std::fs::read(env.data().join("notified.json")).ok(), notified);
    let (exit, e) = env.fails(&["watch", "--interval", "0"]);
    assert_eq!((exit, e["code"].as_str().unwrap()), (1, "usage"));

    // Once the reminders left iCloud, the files say what falls due.
    fake_omacloud(&env, &["Documents"]);
    env.json(&["leave", "--yes"]);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{text}- [ ] Tea 📅 2020-01-02 09:00\n")).unwrap();
    // A file holds a due time to the minute, so look a few minutes back.
    let since = (now - 5 * MINUTE).to_string();
    let said = lines(&["watch", "--since", &since, "--max-polls", "1"]);
    let titles: Vec<&str> = said.iter().map(|l| l["title"].as_str().unwrap()).collect();
    assert!(
        titles.contains(&"Bread") && !titles.contains(&"Tea"),
        "long past is not news: {titles:?}"
    );
    let bread = said.iter().find(|l| l["title"] == "Bread").unwrap();
    assert_eq!(bread["from"], "Groceries");
    assert!(bread["id"].as_str().unwrap().starts_with("Groceries/Bread|"), "{bread}");
}

/// With iCloud's push, `watch` syncs the cache when the reminders change, and says one that falls due at that
/// moment, not at the next look (an hour away here).
#[test]
fn watch_syncs_on_a_push_and_says_a_reminder_as_it_falls_due() {
    use icloud_app::fake_push::FakePush;
    let env = start();
    env.json(&["sync"]);
    let push = FakePush::start();
    let syncs = || {
        env.state
            .requests()
            .iter()
            .filter(|r| r["op"] == "changes/zone")
            .count()
    };
    let mut child = command_at(
        &env.base,
        env.dir.path(),
        &["watch", "--interval", "3600", "--max-polls", "4"],
    )
    .env("ICLOUD_PUSH_MOCK_URL", &push.url)
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    .spawn()
    .unwrap();
    assert!(push.wait_for(20, |s| s.registrations.len() == 1), "registered");
    assert_eq!(
        push.state.lock().unwrap().registrations[0],
        ["com.apple.icloud-container.com.apple.reminders"]
    );
    // The look as push came up syncs; then a reminder due in three seconds is added in iCloud, and pushed.
    let before = syncs();
    let t = std::time::Instant::now();
    while syncs() == before && t.elapsed().as_secs() < 20 {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    std::thread::sleep(std::time::Duration::from_millis(100));
    let due = now_ms() + 800;
    env.state.put(fake::reminder(
        "REM-PUSHED",
        "List/LIST-GROCERIES",
        "Pushed",
        "",
        Some(due),
        now_ms() - MINUTE,
    ));
    assert_eq!(push.push("com.apple.icloud-container.com.apple.reminders"), 1);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let ended = now_ms();
    let _ = child.kill();
    let out = child.wait_with_output().unwrap();
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let line: Value = serde_json::from_str(stdout(&out).trim_end()).unwrap();
    assert_eq!((&line["title"], &line["at"]), (&json!("Pushed"), &json!(due)));
    assert!(
        (0..3_000).contains(&(ended - due)),
        "said {}ms after it fell due",
        ended - due
    );
    assert!(env.notifications().is_empty(), "no notification");
}

#[test]
fn leave_refuses_until_omacloud_can_take_the_folder() {
    let env = start();
    let dir = folder(&env);
    assert!(dir.join(".nosync").is_file(), "iCloud's folder carries the marker");
    // not installed
    let (exit, e) = env.fails(&["leave", "--yes"]);
    assert_eq!((exit, e["code"].as_str().unwrap()), (1, "omacloud_missing"));
    assert!(e["hint"].as_str().unwrap().contains("https://omacloud.computer"), "{e}");
    // installed, but ~/Documents is not synced here
    fake_omacloud(&env, &["Work"]);
    let (exit, e) = env.fails(&["leave", "--yes"]);
    assert_eq!((exit, e["code"].as_str().unwrap()), (1, "omacloud_folder_off"));
    assert!(
        e["hint"].as_str().unwrap().contains("omacloud folders add ~/Documents"),
        "{e}"
    );
    // ready, but nobody to ask and no --yes
    fake_omacloud(&env, &["Documents"]);
    let (exit, e) = env.fails(&["leave"]);
    assert_eq!((exit, e["code"].as_str().unwrap()), (1, "usage"));
    // nothing changed
    assert!(!env.left_file().exists());
    assert!(dir.join(".nosync").is_file());
    assert!(!env.dir.path().join("omacloud.log").exists());
}

#[test]
fn leave_syncs_a_last_time_then_hands_the_folder_to_omacloud() {
    let env = start();
    let dir = folder(&env);
    let path = dir.join("Groceries.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{text}- [ ] Tea\n")).unwrap();
    fake_omacloud(&env, &["Documents"]);
    let out = env.json(&["leave", "--yes"]);
    assert_eq!(out["folder"], json!(dir));
    assert_eq!(
        (out["already"].clone(), out["omacloud_synced"].clone()),
        (json!(false), json!(true))
    );
    assert!(out["lost"]["completed_long_ago"].is_number(), "{out}");
    // the file's edit reached iCloud before leaving
    assert!(all_titles(&env, "Groceries").contains(&"Tea".to_owned()));
    assert!(env.left_file().is_file());
    assert!(!dir.join(".nosync").exists(), "Omacloud takes the folder now");
    assert_eq!(
        std::fs::read_to_string(env.dir.path().join("omacloud.log")).unwrap(),
        "sync --json\n"
    );

    // From now on nothing talks to iCloud.
    let before = env.ops().len();
    let (exit, e) = env.fails(&["sync"]);
    assert_eq!((exit, e["code"].as_str().unwrap()), (1, "left_icloud"));
    let out = env.json(&["background", "--sync"]);
    assert_eq!(
        (out["left"].clone(), out["synced"].clone()),
        (json!(true), json!(false))
    );
    std::fs::write(&path, "# Groceries\n\n- [ ] Only here now\n").unwrap();
    env.json(&["background"]);
    assert_eq!(env.ops().len(), before, "no request after leaving: {:?}", env.ops());
    assert!(!dir.join(".nosync").exists(), "the timer puts no marker back");
    assert!(!all_titles(&env, "Groceries").contains(&"Only here now".to_owned()));
    // Again: no question, the folder handed over once more.
    let out = env.json(&["leave"]);
    assert_eq!(out["already"], true);
}

#[test]
fn after_leaving_the_files_notify_when_due() {
    let env = start();
    let dir = folder(&env);
    fake_omacloud(&env, &["Documents"]);
    env.json(&["leave", "--yes"]);
    let notified_before = env.notifications().len();
    let path = dir.join("Work.md");
    let soon = jiff::Timestamp::from_millisecond(now_ms() + 2 * MINUTE)
        .unwrap()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .strftime("%Y-%m-%d %H:%M")
        .to_string();
    std::fs::write(
        &path,
        format!("# Work\n\n- [ ] Send the quote 📅 {soon}\n- [ ] Plan 📅 tomorrow 9:00\n- [x] Done 📅 {soon}\n"),
    )
    .unwrap();
    // seen waiting; the relative date is pinned
    let out = env.json(&["background"]);
    assert_eq!(out["notified"], json!([]));
    assert_eq!(out["pinned"], json!(["Work.md"]));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        !text.contains("tomorrow") && text.contains("- [ ] Plan 📅 20"),
        "{text}"
    );
    // three minutes on: once
    let later = [("ICLOUD_REMINDERS_FOLDER_CLOCK_MS", "180000")];
    let out = envelope(&env.run_with(&["background"], &later).stdout)["data"].clone();
    assert_eq!(out["notified"], json!([{"list": "Work", "title": "Send the quote"}]));
    let shown = env.notifications();
    assert_eq!(shown.len(), notified_before + 1);
    assert_eq!(shown.last().unwrap()[6], "Send the quote");
    assert!(shown.last().unwrap()[7].starts_with("Work · "), "{shown:?}");
    let out = envelope(&env.run_with(&["background"], &later).stdout)["data"].clone();
    assert_eq!(out["notified"], json!([]));
    // as the timer runs it: nothing to say, nothing printed
    assert_eq!(stdout(&env.run_with(&["background", "--styled"], &later)), "");
}

/// What a command said where `GHOST_SOURCES` names a file: one JSON object a line.
fn said(file: &Path) -> Vec<Value> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// `list` and `show` print the reminders the cache holds, each with the id
/// `show` and `open` take, and say them where `GHOST_SOURCES` names a file.
/// They read only: nothing is asked of iCloud and no file is written.
#[test]
fn list_and_show_read_what_is_held_and_say_what_they_showed() {
    let env = start();
    let now = now_ms();
    let mut flagged = fake::reminder(
        "REM-TEA",
        "List/LIST-GROCERIES",
        "Tea",
        "Green, loose",
        Some(now + 2 * 24 * 60 * MINUTE),
        now - 10 * MINUTE,
    );
    flagged["fields"]["Flagged"] = json!({ "type": "INT64", "value": 1 });
    flagged["fields"]["Priority"] = json!({ "type": "INT64", "value": 1 });
    env.state.put(flagged);
    let mut sub = fake::reminder("REM-BAGS", "List/LIST-GROCERIES", "Bags", "", None, now - 10 * MINUTE);
    sub["fields"]["ParentReminder"] = json!({
        "type": "REFERENCE",
        "value": { "recordName": "Reminder/REM-TEA", "action": "VALIDATE" }
    });
    env.state.put(sub);
    // Before any sync there is nothing held, and that is an empty list, not a failure.
    assert_eq!(env.json(&["list"]), json!([]));
    env.json(&["sync"]);
    let asked = env.ops().len();
    let home = env.dir.path().join("home");
    let before = std::fs::read_dir(home.join("Documents/Reminders")).map_or(0, Iterator::count);

    let ids = |args: &[&str]| -> Vec<String> {
        let data = env.json(args);
        data.as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap().to_owned())
            .collect()
    };
    // Open ones, the due by due time, then the undated in their list's order.
    assert_eq!(
        ids(&["list"]),
        [
            "REM-MILK",
            "REM-CALL",
            "REM-TEA",
            "REM-PASSPORT",
            "REM-EGGS",
            "REM-BAGS"
        ]
    );
    assert_eq!(ids(&["list", "--done"]), ["REM-PAINT"]);
    assert_eq!(ids(&["list", "--include-done"]).len(), 7);
    assert_eq!(
        ids(&["list", "--list", "groceries"]),
        ["REM-MILK", "REM-TEA", "REM-EGGS", "REM-BAGS"]
    );
    assert_eq!(ids(&["list", "--flagged"]), ["REM-TEA"]);
    assert_eq!(ids(&["search", "LOOSE green"]), ["REM-TEA"]);
    assert_eq!(ids(&["search", "passport photos"]), ["REM-PASSPORT"]);
    assert_eq!(ids(&["list", "--limit", "2"]), ["REM-MILK", "REM-CALL"]);
    // Due before a time, and at or after one; what has no due date is in neither.
    assert_eq!(ids(&["list", "--due-before", "+1h"]), ["REM-MILK"]);
    assert_eq!(
        ids(&["list", "--due-after", "+1h"]),
        ["REM-CALL", "REM-TEA", "REM-PASSPORT"]
    );
    assert_eq!(
        ids(&["list", "--due-after", "+1h", "--due-before", "+1d"]),
        ["REM-CALL"]
    );
    assert_eq!(
        env.ok(&["list", "--list", "Reminders", "--ids-only"]),
        "REM-CALL\nREM-PASSPORT\n"
    );
    assert_eq!(env.ok(&["list", "--count"]).trim(), "6");
    let text = env.ok(&["list", "--styled", "--flagged"]);
    assert!(
        text.starts_with("REM-TEA\t[ ]\tTea\tGroceries\tdue ") && text.contains("high priority, flagged"),
        "{text}"
    );
    let (_, e) = env.fails(&["list", "--list", "Nowhere"]);
    assert_eq!(e["code"], "not_found", "{e}");

    // One reminder in full.
    let tea = env.json(&["show", "REM-TEA"]);
    for (field, value) in [
        ("id", json!("REM-TEA")),
        ("title", json!("Tea")),
        ("list", json!("Groceries")),
        ("all_day", json!(false)),
        ("priority", json!("high")),
        ("flagged", json!(true)),
        ("tags", json!([])),
        ("notes", json!("Green, loose")),
        (
            "subtasks",
            json!([{ "id": "REM-BAGS", "title": "Bags", "done": false }]),
        ),
        ("parent", Value::Null),
        ("done", json!(false)),
    ] {
        assert_eq!(tea[field], value, "{field} of {tea}");
    }
    let due_at = tea["due_at"].as_i64().unwrap();
    assert!((due_at - (now + 2 * 24 * 60 * MINUTE)).abs() < MINUTE, "{tea}");
    assert_eq!(tea["due"].as_str().unwrap().len(), "2026-10-10 17:30".len(), "{tea}");
    assert_eq!(env.json(&["show", "REM-BAGS"])["parent"], "REM-TEA");
    assert_eq!(env.json(&["show", "REM-PAINT"])["done"], true);
    assert_eq!(env.ok(&["show", "REM-TEA", "--ids-only"]), "REM-TEA\n");
    let text = env.ok(&["show", "REM-TEA", "--styled"]);
    assert!(
        text.starts_with("[ ] Tea\n  list:      Groceries\n  id:        REM-TEA\n"),
        "{text}"
    );
    assert!(
        text.contains("  [ ] Bags  (REM-BAGS)") && text.contains("\n  Green, loose"),
        "{text}"
    );
    let (_, e) = env.fails(&["show", "REM-NONE"]);
    assert_eq!(
        (&e["code"], &e["hint"]),
        (&json!("not_found"), &json!("run `icloud reminders list` for the ids"))
    );
    for id in ["Reminder/REM-TEA", "two words", ""] {
        let (_, e) = env.fails(&["show", id]);
        assert_eq!(e["code"], "usage", "{id:?}: {e}");
    }

    // Where a harness asked: a line an item, the id the one `show` and `open` take.
    let file = env.dir.path().join("sources.jsonl");
    let sources = [("GHOST_SOURCES", file.to_str().unwrap())];
    let out = env.run_with(&["list", "--list", "Groceries", "--limit", "2"], &sources);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let out = env.run_with(&["show", "REM-MILK", "--ids-only"], &sources);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    // A failure shows nothing, and a command that shows no reminder says nothing.
    env.run_with(&["show", "REM-NONE"], &sources);
    // Read only, all of it: iCloud was asked nothing since the sync, and the folder is as it was.
    assert_eq!(env.ops().len(), asked, "{:?}", env.ops());
    assert_eq!(
        std::fs::read_dir(home.join("Documents/Reminders")).map_or(0, Iterator::count),
        before
    );
    env.run_with(&["sync"], &sources);
    let lines = said(&file);
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(
        lines[0],
        json!({
            "app": "icloud", "id": "reminders:REM-MILK", "how": "listed", "title": "Milk",
            "from": "Groceries", "at": lines[0]["at"], "text": "Oat, 2 cartons"
        })
    );
    assert!(
        (lines[0]["at"].as_i64().unwrap() - (now - MINUTE)).abs() < MINUTE,
        "{lines:?}"
    );
    assert_eq!(
        (&lines[1]["id"], &lines[1]["how"], &lines[1]["at"]),
        (&json!("reminders:REM-TEA"), &json!("listed"), &json!(due_at))
    );
    assert_eq!(
        (&lines[2]["id"], &lines[2]["how"]),
        (&json!("reminders:REM-MILK"), &json!("read"))
    );
    // Every id a line records is one `show` takes.
    for line in &lines {
        assert_eq!(
            env.json(&["show", line["id"].as_str().unwrap().strip_prefix("reminders:").unwrap()])["title"],
            line["title"]
        );
    }
}

/// Once the reminders left iCloud the files are what `list` and `show`
/// read: a reminder's id is its list and title, and `open` with one opens
/// the window as it is then (where the files are), with no id.
#[test]
fn after_leaving_list_and_show_read_the_files() {
    let env = start();
    let dir = folder(&env);
    fake_omacloud(&env, &["Documents"]);
    env.json(&["leave", "--yes"]);
    std::fs::write(
        dir.join("Work.md"),
        "# Work\n\n- [ ] Send the quote #client 🚩 🔼 📅 2030-01-02 09:00\n    Ask for the PO.\n    - [ ] Find the PO\n",
    )
    .unwrap();
    let asked = env.ops().len();
    let work = env.json(&["list", "--list", "work"]);
    let ids: Vec<&str> = work
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["Work/Send the quote", "Work/Find the PO"]);
    let quote = env.json(&["show", "Work/Send the quote"]);
    assert_eq!(
        quote,
        json!({
            "id": "Work/Send the quote", "title": "Send the quote", "list": "Work",
            "due": "2030-01-02 09:00", "due_at": 1_893_574_800_000i64, "all_day": false,
            "priority": "medium", "flagged": true, "tags": ["client"], "notes": "Ask for the PO.",
            "subtasks": [{ "id": "Work/Find the PO", "title": "Find the PO", "done": false }],
            "parent": null, "done": false
        })
    );
    assert!(
        env.json(&["list"])
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == "Groceries/Eggs")
    );
    let (_, e) = env.fails(&["show", "Work/Nothing"]);
    assert_eq!(e["code"], "not_found");
    let (_, e) = env.fails(&["show", "REM-MILK"]);
    assert_eq!(e["code"], "usage");
    assert_eq!(env.ops().len(), asked, "{:?}", env.ops());

    let app = env.dir.path().join("icloud-reminders-app");
    let marker = env.dir.path().join("ran");
    write_script(
        &app,
        &format!("#!/bin/sh\necho \"$#\" \"$@\" > '{}'\nexit 0\n", marker.display()),
    );
    let vars = [("ICLOUD_REMINDERS_APP", app.to_str().unwrap())];
    let out = env.run_with(&["open", "Work/Send the quote"], &vars);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), "0");
    std::fs::remove_file(&marker).unwrap();
    assert_eq!(
        failure(&env.run_with(&["open", "Work/Nothing"], &vars))["error"]["code"],
        "not_found"
    );
    assert!(!marker.exists());
}

/// `icloud reminders open ID` becomes the window's binary with `open` and
/// the id as one argument, for the ids `list` gives (the ones a line of
/// `GHOST_SOURCES` records). Anything else after `open` opens nothing: an
/// id not written as one is a usage error, one no reminder has not_found.
#[test]
fn open_with_an_id_runs_the_app_at_that_reminder() {
    let env = start();
    env.json(&["sync"]);
    let asked = env.ops().len();
    let app = env.dir.path().join("icloud-reminders-app");
    let marker = env.dir.path().join("ran");
    write_script(
        &app,
        &format!("#!/bin/sh\necho \"$#\" \"$@\" > '{}'\nexit 7\n", marker.display()),
    );
    let vars = [("ICLOUD_REMINDERS_APP", app.to_str().unwrap())];
    let listed = env.ok(&["list", "--include-done", "--ids-only"]);
    assert_eq!(listed.lines().count(), 5);
    for id in listed.lines() {
        let _ = std::fs::remove_file(&marker);
        let out = env.run_with(&["open", id], &vars);
        assert_eq!(code(&out), 7, "{id}: {}", stderr(&out));
        assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), format!("2 open {id}"));
    }
    std::fs::remove_file(&marker).unwrap();
    for (args, wanted) in [
        (&["open", "REM-NONE"][..], "not_found"),
        (&["open", "Reminder/REM-MILK"], "usage"),
        (&["open", "rem-milk"], "not_found"),
        (&["open", "two words"], "usage"),
        (&["open", ""], "usage"),
        (&["open", "REM-MILK", "REM-EGGS"], "usage"),
        (&["open", "--", "-REM-MILK"], "usage"),
        (&["open", "-REM-MILK"], "usage"),
    ] {
        let out = env.run_with(args, &vars);
        assert_eq!(failure(&out)["error"]["code"], wanted, "{args:?}");
        assert!(!marker.exists(), "{args:?} opened the window");
    }
    // Opening asks iCloud nothing.
    assert_eq!(env.ops().len(), asked, "{:?}", env.ops());
}

/// `done` completes one reminder in iCloud with one write and `undone` reopens it: what the bar widget's card
/// runs for a due reminder's box. One that is as asked already sends nothing, the folder's file follows without
/// undoing it, an id that is none changes nothing, and neither says anything where `GHOST_SOURCES` names a file.
#[test]
fn done_completes_one_reminder_and_undone_reopens_it() {
    let env = start();
    let dir = folder(&env);
    let file = env.dir.path().join("sources.jsonl");
    let sources = [("GHOST_SOURCES", file.to_str().unwrap())];
    let writes = modifies(&env);

    let out = env.run_with(&["edit", "REM-MILK", "--done"], &sources);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v = envelope(&out.stdout);
    assert_eq!(
        v["data"],
        json!({"id": "REM-MILK", "title": "Milk", "list": "Groceries", "done": true, "changed": true})
    );
    assert_eq!(v["summary"], "Completed \"Milk\"");
    assert!(reminder(&env, "REM-MILK").completed);
    assert_eq!(modifies(&env), writes + 1);
    assert_eq!(env.ok(&["edit", "REM-EGGS", "--done", "--ids-only"]).trim(), "REM-EGGS");
    assert_eq!(modifies(&env), writes + 2);
    // Held here at once: no sync is needed for `list` to agree.
    let open = env.ok(&["list", "--ids-only"]);
    assert!(!open.contains("REM-MILK") && !open.contains("REM-EGGS"), "{open}");
    assert!(env.ok(&["list", "--done", "--ids-only"]).contains("REM-MILK"));

    // Completed already: said, and nothing is sent.
    let again = env.json(&["edit", "REM-MILK", "--done"]);
    assert_eq!((&again["done"], &again["changed"]), (&json!(true), &json!(false)));
    assert_eq!(env.ok(&["edit", "REM-MILK", "--done", "--count"]).trim(), "0");
    assert_eq!(modifies(&env), writes + 2);

    // The timer's folder run ticks the lines, and takes the unticked ones it wrote before for no edit.
    env.json(&["background", "--sync"]);
    let groceries = std::fs::read_to_string(dir.join("Groceries.md")).unwrap();
    assert!(groceries.contains("- [x] Milk"), "{groceries}");
    assert!(groceries.contains("- [x] Eggs"), "{groceries}");
    assert!(reminder(&env, "REM-MILK").completed);
    assert_eq!(modifies(&env), writes + 2);

    // The way back, by the same id.
    let back = env.run_with(&["edit", "REM-MILK", "--undone"], &sources);
    assert_eq!(code(&back), 0, "{}", stderr(&back));
    let v = envelope(&back.stdout);
    assert_eq!(
        v["data"],
        json!({"id": "REM-MILK", "title": "Milk", "list": "Groceries", "done": false, "changed": true})
    );
    assert_eq!(v["summary"], "Reopened \"Milk\"");
    assert!(!reminder(&env, "REM-MILK").completed);
    assert_eq!(modifies(&env), writes + 3);
    let again = env.json(&["edit", "REM-MILK", "--undone"]);
    assert_eq!((&again["done"], &again["changed"]), (&json!(false), &json!(false)));
    assert_eq!(modifies(&env), writes + 3);
    env.json(&["background", "--sync"]);
    let groceries = std::fs::read_to_string(dir.join("Groceries.md")).unwrap();
    assert!(groceries.contains("- [ ] Milk"), "{groceries}");
    assert!(reminder(&env, "REM-EGGS").completed);

    // An id that is none: refused before anything is asked of iCloud.
    let asked = env.ops().len();
    for flag in ["--done", "--undone"] {
        for (args, wanted) in [
            (&["edit", "REM-NONE", flag][..], "not_found"),
            (&["edit", "Reminder/REM-MILK", flag], "usage"),
            (&["edit", "two words", flag], "usage"),
            (&["edit", "", flag], "usage"),
            (&["edit", flag], "usage"),
            (&["edit", "REM-MILK", "REM-EGGS", flag], "usage"),
            (&["edit", flag, "--", "-REM-MILK"], "usage"),
        ] {
            let (exit, error) = env.fails(args);
            assert_eq!((exit, error["code"].as_str()), (1, Some(wanted)), "{args:?}");
        }
    }
    assert_eq!(env.ops().len(), asked, "{:?}", env.ops());
    // Signed out: the write fails as every command's does, and nothing is taken as done.
    *env.state.signed_out.lock().unwrap() = true;
    let (_, error) = env.fails(&["edit", "REM-MILK", "--done"]);
    assert_eq!(error["code"], "sign_in_required");
    *env.state.signed_out.lock().unwrap() = false;
    assert!(!reminder(&env, "REM-MILK").completed);
    // A change says nothing of what a command showed.
    assert!(!file.exists(), "{:?}", said(&file));
}

/// Once the reminders left iCloud the files are the reminders: every write refuses, as `sync` does.
#[test]
fn after_leaving_the_writes_are_refused() {
    let env = start();
    env.json(&["sync"]);
    std::fs::create_dir_all(env.data()).unwrap();
    let folder = env.dir.path().join("home/Documents/Reminders");
    std::fs::write(
        env.left_file(),
        json!({"version": 1, "at": 1, "folder": folder}).to_string(),
    )
    .unwrap();
    let writes = modifies(&env);
    for args in [
        &["edit", "REM-MILK", "--done"][..],
        &["edit", "REM-MILK", "--undone"],
        &["edit", "REM-MILK", "--title", "x"],
        &["add", "x"],
        &["delete", "REM-MILK", "--yes"],
        &["lists", "add", "x"],
        &["lists", "edit", "Groceries", "--name", "x"],
        &["lists", "delete", "Groceries", "--yes"],
    ] {
        let (_, error) = env.fails(args);
        assert_eq!(error["code"], "left_icloud", "{args:?}");
    }
    assert_eq!(modifies(&env), writes);
}

/// `add`, `edit` and `delete` change one reminder in iCloud at once, as the window does; the timer brings the file.
#[test]
fn add_edit_and_delete_change_one_reminder_in_icloud() {
    let env = start();
    env.json(&["sync"]);
    // Two lists: one has to be named.
    let (_, error) = env.fails(&["add", "Bread"]);
    assert_eq!(error["code"], "usage");
    let (_, error) = env.fails(&["add", "Bread", "--list", "Nowhere"]);
    assert_eq!(error["code"], "not_found");
    let writes = modifies(&env);
    let dry = env.json(&["add", "Bread", "--list", "groceries", "--dry-run"]);
    assert_eq!(dry["dry_run"], true);
    assert_eq!(modifies(&env), writes, "a dry run sends nothing");

    let added = env.json(&[
        "add",
        "Bread",
        "--list",
        "groceries",
        "--notes",
        "Rye",
        "--due",
        "2030-01-02 09:30",
        "--priority",
        "high",
        "--flagged",
        "--tag",
        "bakery",
    ]);
    let id = added["id"].as_str().unwrap().to_owned();
    assert_eq!(
        (&added["title"], &added["list"]),
        (&json!("Bread"), &json!("Groceries"))
    );
    let bread = reminder(&env, &id);
    assert_eq!((bread.notes.as_str(), bread.priority, bread.flagged), ("Rye", 1, true));
    assert_eq!(bread.list_id, "List/LIST-GROCERIES");
    assert!(bread.due.is_some());
    // The cache has it at once: show and search find it, by the id add printed.
    assert_eq!(env.json(&["show", &id])["tags"], json!(["bakery"]));
    assert_eq!(env.ok(&["search", "rye", "--ids-only"]).trim(), id);

    // A subtask is in its parent's list.
    let sub = env.json(&["add", "Slice it", "--list", "Groceries", "--parent", &id]);
    let sub_id = sub["id"].as_str().unwrap();
    assert_eq!(
        reminder(&env, sub_id).parent_id.as_deref(),
        Some(format!("Reminder/{id}").as_str())
    );
    let (_, error) = env.fails(&["add", "Elsewhere", "--list", "Reminders", "--parent", &id]);
    assert_eq!(error["code"], "usage");

    // Only what the options name changes.
    let edited = env.json(&[
        "edit",
        &id,
        "--title",
        "Sourdough",
        "--no-due",
        "--unflagged",
        "--tags",
        "",
    ]);
    assert_eq!(
        (&edited["title"], &edited["changed"]),
        (&json!("Sourdough"), &json!(true))
    );
    let bread = reminder(&env, &id);
    assert_eq!(
        (bread.title.as_str(), bread.notes.as_str(), bread.priority),
        ("Sourdough", "Rye", 1)
    );
    assert!(!bread.flagged && bread.due.is_none());
    assert_eq!(env.json(&["show", &id])["tags"], json!([]));
    let (_, error) = env.fails(&["edit", &id]);
    assert_eq!(error["code"], "usage", "nothing to change");
    let (_, error) = env.fails(&["edit", &id, "--tags", "two words"]);
    assert_eq!(error["code"], "usage");

    // Delete asks; with --yes it is gone, from the cache too.
    let (_, error) = env.fails(&["delete", &id]);
    assert_eq!(error["code"], "usage");
    assert_eq!(
        error["hint"],
        "Nothing was deleted. Try: `icloud reminders delete ... --dry-run` to preview, or confirm with the user and pass `--yes`"
    );
    let writes = modifies(&env);
    assert_eq!(env.json(&["delete", &id, "--dry-run"])["dry_run"], true);
    assert_eq!(modifies(&env), writes);
    let deleted = env.json(&["delete", &id, "--yes"]);
    assert_eq!(
        (&deleted["deleted"], &deleted["list"]),
        (&json!(true), &json!("Groceries"))
    );
    assert!(in_icloud(&env).1.iter().all(|r| r.uuid() != id));
    assert_eq!(env.fails(&["show", &id]).1["code"], "not_found");
    // The timer writes the file as iCloud has it.
    env.json(&["background", "--sync"]);
    let groceries = std::fs::read_to_string(env.dir.path().join("home/Documents/Reminders/Groceries.md")).unwrap();
    assert!(!groceries.contains("Sourdough"), "{groceries}");
}

/// The lists: listed from the cache, made, renamed and deleted (with their reminders) in iCloud at once.
#[test]
fn lists_are_listed_made_renamed_and_deleted() {
    let env = start();
    env.json(&["sync"]);
    let lists = env.json(&["lists", "list"]);
    let names: Vec<&str> = lists
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Groceries", "Reminders"]);
    assert_eq!(lists[0]["id"], "LIST-GROCERIES");
    assert_eq!(
        env.ok(&["lists", "list", "--limit", "1", "--count"]).trim(),
        "1",
        "the page's"
    );
    let page = run_envelope(&env, &["lists", "list", "--limit", "1"]);
    assert_eq!(page["meta"]["next_page_token"], "o1");
    let rest = env.json(&["lists", "list", "--limit", "1", "--page-token", "o1"]);
    assert_eq!(rest[0]["name"], "Reminders");

    let (_, error) = env.fails(&["lists", "add", "groceries"]);
    assert_eq!(error["code"], "exists");
    let made = env.json(&["lists", "add", "Hardware"]);
    let id = made["id"].as_str().unwrap().to_owned();
    assert!(in_icloud(&env).0.iter().any(|l| l.name == "Hardware"));
    env.json(&["add", "Nails", "--list", "Hardware"]);

    let renamed = env.json(&["lists", "edit", &id, "--name", "Tools"]);
    assert_eq!(
        (&renamed["from"], &renamed["name"]),
        (&json!("Hardware"), &json!("Tools"))
    );
    assert!(in_icloud(&env).0.iter().any(|l| l.name == "Tools"));

    let (_, error) = env.fails(&["lists", "delete", "Tools"]);
    assert_eq!(error["code"], "usage");
    let deleted = env.json(&["lists", "delete", "tools", "--yes"]);
    assert_eq!(deleted["reminders"], 1);
    let (lists, reminders) = in_icloud(&env);
    assert!(lists.iter().all(|l| l.name != "Tools"));
    assert!(reminders.iter().all(|r| r.title != "Nails"));
}

/// `list` and `search` page: --limit, --page-token from meta.next_page_token, and --all.
#[test]
fn list_pages() {
    let env = start();
    env.json(&["sync"]);
    let first = run_envelope(&env, &["list", "--include-done", "--limit", "3"]);
    assert_eq!(first["data"].as_array().unwrap().len(), 3);
    let token = first["meta"]["next_page_token"].as_str().unwrap().to_owned();
    let total = env.json(&["list", "--include-done"]).as_array().unwrap().len();
    assert!(total > 3, "{total}");
    let rest = env.json(&["list", "--include-done", "--limit", "3", "--page-token", &token]);
    assert_eq!(rest.as_array().unwrap().len(), (total - 3).min(3));
    let all = run_envelope(&env, &["list", "--include-done", "--limit", "3", "--all"]);
    assert_eq!(all["data"].as_array().unwrap().len(), total);
    assert!(all.get("meta").is_none(), "{all}");
    assert_eq!(env.fails(&["list", "--page-token", "zzz"]).1["code"], "usage");
    let status = env.json(&["status"]);
    assert_eq!((&status["lists"], &status["left_icloud"]), (&json!(2), &json!(false)));
    assert!(status["synced_at"].is_i64());
}

#[test]
fn e2b_empathy_title_flag_numeric_priority_and_empty_search() {
    let env = start();
    env.json(&["sync"]);

    // Cross-OS --title flag and numeric priority alias (1 = high) work on reminders add.
    let added = env.json(&[
        "add",
        "--title",
        "Buy oat milk",
        "--list",
        "Groceries",
        "--priority",
        "1",
    ]);
    assert_eq!(added["title"], "Buy oat milk");
    assert_eq!(added["changed"], true);

    // Empty search prints explicit No matches (0). in styled text and [] in JSON.
    let empty_json = run_envelope(&env, &["search", "zzzz-never-matches"]);
    assert_eq!(empty_json["data"], json!([]));
    let styled = env.run(&["search", "zzzz-never-matches", "--styled"]);
    assert_eq!(code(&styled), 0);
    assert_eq!(stdout(&styled), "No matches (0).\n");
    assert!(!stdout(&styled).contains('\x1b'));
}

/// The whole envelope of a run that worked.
fn run_envelope(env: &Env, args: &[&str]) -> Value {
    let out = env.run(args);
    assert_eq!(code(&out), 0, "{args:?}: {}", stderr(&out));
    envelope(&out.stdout)
}
