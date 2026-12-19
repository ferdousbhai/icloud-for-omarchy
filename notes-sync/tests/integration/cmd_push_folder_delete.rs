//! Deleting a folder directory that looks empty here, when the folder still
//! holds notes this vault never tracks (locked or unsyncable ones).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use icloud_notes_sync::cloudkit::transport::{Cassette, ReplayTransport};
use icloud_notes_sync::cloudkit::{CkError, Database, Transport};
use icloud_notes_sync::cmd::clone::{CloneOptions, run_clone_with};
use icloud_notes_sync::cmd::plan::{PlanEntryKind, PlanResolution};
use icloud_notes_sync::cmd::pull::run_pull_with;
use icloud_notes_sync::cmd::push::{PushOptions, PushResult, run_push_with};
use icloud_notes_sync::cmd::remote::{Connector, FnConnector, Remote};
use icloud_notes_sync::cmd::{Error, NoProgress};
use icloud_notes_sync::vault::state::{Account, read_clone_state};
use serde_json::{Value, json};

const PRIVATE: &str = "/database/1/com.apple.notes/production/private";
const FOLDER: &str = "F-PRIVATE";

fn cassette(name: &str) -> Cassette {
    Cassette::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/differential/cassettes")
            .join(name),
    )
    .unwrap()
}

fn replay(cassette: Cassette, log: PathBuf) -> impl Connector {
    FnConnector(move || -> Result<Remote, Error> {
        let account = Account {
            apple_id: cassette.account.apple_id.clone(),
            dsid: cassette.account.dsid.clone(),
        };
        let transport = ReplayTransport::from_cassette(cassette.clone(), Some(log.clone()))?;
        Ok(Remote {
            db: Database::new(Box::new(transport)),
            account,
        })
    })
}

/// The private zone as it stands: nothing changed since `token`, and every
/// record in `records`.
struct Server {
    token: String,
    records: Mutex<Vec<Value>>,
    log: Arc<Mutex<Vec<(String, Value)>>>,
}

impl Server {
    fn new(token: String, records: Vec<Value>, log: Arc<Mutex<Vec<(String, Value)>>>) -> Self {
        Self {
            token,
            records: Mutex::new(records),
            log,
        }
    }
}

impl Transport for Server {
    fn post_json(&self, path: &str, body: &Value) -> Result<Value, CkError> {
        self.log.lock().unwrap().push((path.to_owned(), body.clone()));
        let path = path.split('?').next().unwrap_or(path);
        let zone = json!({ "zoneName": "Notes", "ownerRecordName": "_defaultOwner" });
        Ok(match path.strip_prefix(PRIVATE) {
            Some("/changes/zone") => {
                let since = body["zones"][0]["syncToken"].as_str();
                let records = if since == Some(self.token.as_str()) {
                    vec![]
                } else {
                    self.records.lock().unwrap().clone()
                };
                json!({ "zones": [{ "zoneID": zone, "moreComing": false, "syncToken": self.token, "records": records }] })
            }
            Some("/records/lookup") => {
                let wanted: Vec<&Value> = body["records"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| &r["recordName"])
                    .collect();
                let records = self.records.lock().unwrap();
                let found: Vec<Value> = records
                    .iter()
                    .filter(|r| wanted.contains(&&r["recordName"]))
                    .cloned()
                    .collect();
                json!({ "records": found })
            }
            Some("/records/modify") => {
                let mut records = self.records.lock().unwrap();
                let mut done = Vec::new();
                for op in body["operations"].as_array().unwrap() {
                    let kind = op["operationType"].as_str().unwrap_or("delete");
                    let name = op["record"]["recordName"].as_str().unwrap().to_owned();
                    match kind {
                        "update" => {
                            let stored = records
                                .iter_mut()
                                .find(|r| r["recordName"].as_str() == Some(name.as_str()))
                                .expect("record to update");
                            if let Some(fields) = op["record"]["fields"].as_object() {
                                let dest = stored["fields"].as_object_mut().unwrap();
                                for (k, v) in fields {
                                    if v.as_object().is_some_and(|o| o.is_empty()) {
                                        dest.remove(k);
                                    } else {
                                        // Answered with its type, which an update leaves out.
                                        let mut field = v.clone();
                                        if let Some(kind) = dest.get(k).and_then(|f| f.get("type")) {
                                            field["type"] = kind.clone();
                                        }
                                        dest.insert(k.clone(), field);
                                    }
                                }
                            }
                            if let Some(parent) = op["record"].get("parent") {
                                stored["parent"] = parent.clone();
                            }
                            let next_tag = format!("{}-u", stored["recordChangeTag"].as_str().unwrap_or("0"));
                            stored["recordChangeTag"] = json!(next_tag);
                            done.push(stored.clone());
                        }
                        "delete" => {
                            // Mirror CloudKit: deleting a record while another live
                            // record still points to it via `parent` fails with
                            // VALIDATING_REFERENCE_ERROR.
                            let blocker = records.iter().find(|r| {
                                r["recordName"].as_str() != Some(name.as_str())
                                    && !r["deleted"].as_bool().unwrap_or(false)
                                    && r["parent"]["recordName"].as_str() == Some(name.as_str())
                            });
                            if let Some(holder) = blocker {
                                done.push(json!({
                                    "recordName": name,
                                    "serverErrorCode": "VALIDATING_REFERENCE_ERROR",
                                    "reason": format!(
                                        "recordID={}, title=Record delete would violate validating reference",
                                        holder["recordName"].as_str().unwrap_or("")
                                    ),
                                }));
                            } else {
                                if let Some(stored) = records
                                    .iter_mut()
                                    .find(|r| r["recordName"].as_str() == Some(name.as_str()))
                                {
                                    stored["deleted"] = json!(true);
                                }
                                done.push(json!({ "recordName": name, "deleted": true }));
                            }
                        }
                        other => panic!("unexpected operationType: {other}"),
                    }
                }
                json!({ "records": done })
            }
            _ if path.ends_with("/shared/changes/database") => {
                json!({ "zones": [], "moreComing": false, "syncToken": "S" })
            }
            _ => panic!("unexpected request to {path}"),
        })
    }

    fn download(&self, url: &str, _dest: &Path) -> Result<u64, CkError> {
        panic!("unexpected download: {url}")
    }
}

fn serve(server: Server) -> impl Connector {
    let server = Arc::new(server);
    FnConnector(move || -> Result<Remote, Error> {
        Ok(Remote {
            db: Database::new(Box::new(Shared(server.clone()))),
            account: Account {
                apple_id: "harness@example.com".into(),
                dsid: "10000000001".into(),
            },
        })
    })
}

struct Shared(Arc<Server>);

impl Transport for Shared {
    fn post_json(&self, path: &str, body: &Value) -> Result<Value, CkError> {
        self.0.post_json(path, body)
    }

    fn download(&self, url: &str, dest: &Path) -> Result<u64, CkError> {
        self.0.download(url, dest)
    }
}

fn folder_record() -> Value {
    json!({
        "recordName": FOLDER, "recordType": "Folder", "recordChangeTag": "2a", "deleted": false,
        "fields": { "TitleEncrypted": { "value": "UHJpdmF0ZQ==", "type": "ENCRYPTED_BYTES" } },
    })
}

/// A record in `FOLDER` that clone and pull skip.
fn skipped_note(record_name: &str, record_type: &str) -> Value {
    json!({
        "recordName": record_name, "recordType": record_type, "recordChangeTag": "3a", "deleted": false,
        "fields": {
            "Folder": {
                "value": {
                    "recordName": FOLDER, "action": "VALIDATE",
                    "zoneID": { "zoneName": "Notes", "ownerRecordName": "_defaultOwner" },
                },
                "type": "REFERENCE",
            },
            "Deleted": { "value": 0, "type": "INT64" },
        },
    })
}

/// tiny-clone plus a "Private" folder holding only `extra`.
fn clone_with(extra: &[Value]) -> (Cassette, Vec<Value>) {
    let mut c = cassette("tiny-clone.json");
    let records = c.interactions[0].response.body.as_mut().unwrap()["zones"][0]["records"]
        .as_array_mut()
        .unwrap();
    records.push(folder_record());
    records.extend_from_slice(extra);
    let all = records.clone();
    (c, all)
}

/// Clones with `extra`, deletes the "Private" directory (empty here) and
/// pushes: the result, and the bodies of the records/modify requests sent.
fn delete_its_folder(vault: &Path, extra: &[Value]) -> (PushResult, Vec<Value>, String, Vec<Value>) {
    let (clone, all_records) = clone_with(extra);
    let summary = run_clone_with(
        &replay(clone, vault.with_extension("clone.json")),
        vault,
        &mut NoProgress,
        &CloneOptions::default(),
    )
    .unwrap();
    assert_eq!(summary.written, 1);
    let state = read_clone_state(vault).unwrap().unwrap();
    assert!(state.folders.as_ref().unwrap().contains_key(FOLDER));
    let folder_dir = vault.join("Private");
    assert_eq!(std::fs::read_dir(&folder_dir).unwrap().count(), 0, "looks empty");
    std::fs::remove_dir(&folder_dir).unwrap();

    let log = Arc::new(Mutex::new(Vec::new()));
    let token = state.sync_token.clone().unwrap();
    let server = Server::new(token.clone(), all_records.clone(), log.clone());
    let result = run_push_with(&serve(server), vault, &mut |_| {}, &PushOptions::default()).unwrap();
    let modifies: Vec<Value> = log
        .lock()
        .unwrap()
        .iter()
        .filter(|(path, _)| path.contains("/records/modify"))
        .map(|(_, body)| body.clone())
        .collect();
    (result, modifies, token, all_records)
}

fn deleting_its_folder_keeps(extra: Value) {
    let dir = icloud_session::temp::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let (result, modifies, token, records) = delete_its_folder(&vault, &[extra]);
    assert!(modifies.is_empty(), "deleted the folder: {modifies:?}");
    let refused = &result
        .entries
        .iter()
        .find(|e| e.entry.file == "Private")
        .expect("a folder entry")
        .entry;
    assert_eq!(refused.resolution, PlanResolution::Refused);
    let reason = refused.reason.as_deref().unwrap_or("");
    assert!(reason.contains("1 note(s) this tool can't sync"), "{reason}");
    let state = read_clone_state(&vault).unwrap().unwrap();
    assert!(state.folders.as_ref().unwrap().contains_key(FOLDER));

    // As the reason says, a pull brings the directory back: the folder
    // still holds that note in iCloud.
    let server = Server::new(token, records, Arc::default());
    run_pull_with(&serve(server), &vault, &mut NoProgress, &mut |_| {}).unwrap();
    assert!(vault.join("Private").is_dir());
}

#[test]
fn a_folder_holding_a_locked_note_is_not_deleted() {
    deleting_its_folder_keeps(skipped_note("LOCKED-1", "PasswordProtectedNote"));
}

#[test]
fn a_folder_holding_an_unreadable_note_is_not_deleted() {
    let mut note = skipped_note("UNREADABLE-1", "Note");
    note["fields"]["TextDataEncrypted"] = json!({ "value": "bm90IGEgbm90ZQ==", "type": "ENCRYPTED_BYTES" });
    deleting_its_folder_keeps(note);
}

#[test]
fn an_empty_folder_and_one_holding_only_deleted_notes_are_deleted() {
    let mut deleted = skipped_note("DELETED-1", "PasswordProtectedNote");
    deleted["deleted"] = json!(true);
    let mut trashed = skipped_note("TRASHED-1", "Note");
    trashed["fields"]["Deleted"]["value"] = json!(1);
    trashed["fields"]["TextDataEncrypted"] = json!({ "value": "bm90IGEgbm90ZQ==", "type": "ENCRYPTED_BYTES" });
    for extra in [vec![], vec![deleted, trashed]] {
        let dir = icloud_session::temp::tempdir().unwrap();
        let vault = dir.path().join("vault");
        let (_, modifies, _, _) = delete_its_folder(&vault, &extra);
        assert_eq!(modifies.len(), 1, "{modifies:?}");
        assert_eq!(modifies[0]["operations"][0]["operationType"], "delete");
        assert_eq!(modifies[0]["operations"][0]["record"]["recordName"], FOLDER);
        let state = read_clone_state(&vault).unwrap().unwrap();
        assert!(!state.folders.as_ref().unwrap().contains_key(FOLDER));
    }
}

/// A folder directory deleted here stays deleted through a pull that runs
/// before the push (a local delete wins over a pull): the push then deletes
/// the folder. The pull used to make the directory again, empty, and the
/// folder stayed in iCloud.
#[test]
fn a_folder_deleted_here_is_not_made_again_by_a_pull_before_the_push() {
    let dir = icloud_session::temp::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let (clone, all_records) = clone_with(&[]);
    run_clone_with(
        &replay(clone, vault.with_extension("clone.json")),
        &vault,
        &mut NoProgress,
        &CloneOptions::default(),
    )
    .unwrap();
    let token = read_clone_state(&vault).unwrap().unwrap().sync_token.unwrap();
    std::fs::remove_dir(vault.join("Private")).unwrap();
    let server = || Server::new(token.clone(), all_records.clone(), Arc::default());
    run_pull_with(&serve(server()), &vault, &mut NoProgress, &mut |_| {}).unwrap();
    assert!(!vault.join("Private").exists());
    let result = run_push_with(&serve(server()), &vault, &mut |_| {}, &PushOptions::default()).unwrap();
    let entry = &result
        .entries
        .iter()
        .find(|e| e.entry.file == "Private")
        .expect("a folder entry")
        .entry;
    assert_eq!(entry.kind, PlanEntryKind::DeleteFolder);
    assert_eq!(entry.resolution, PlanResolution::Ready);
    let state = read_clone_state(&vault).unwrap().unwrap();
    assert!(!state.folders.as_ref().unwrap().contains_key(FOLDER));
}

/// tiny-clone with the note placed inside `Private` (`FOLDER`), including
/// Apple Notes's record-level `parent` pointing at `FOLDER`.
fn clone_with_note_in_private(vault: &Path, options: &CloneOptions) -> (String, Vec<Value>) {
    let mut c = cassette("tiny-clone.json");
    let records = c.interactions[0].response.body.as_mut().unwrap()["zones"][0]["records"]
        .as_array_mut()
        .unwrap();
    records.push(folder_record());
    let note = records
        .iter_mut()
        .find(|r| r["recordType"].as_str() == Some("Note"))
        .unwrap();
    note["fields"]["Folder"]["value"]["recordName"] = json!(FOLDER);
    note["fields"]["Folders"]["value"][0]["recordName"] = json!(FOLDER);
    note["parent"] = json!({ "recordName": FOLDER });
    let all = records.clone();
    run_clone_with(
        &replay(c, vault.with_extension("clone.json")),
        vault,
        &mut NoProgress,
        options,
    )
    .unwrap();
    let token = read_clone_state(vault).unwrap().unwrap().sync_token.unwrap();
    (token, all)
}

fn push_and_assert_folder_deleted(vault: &Path, token: String, records: Vec<Value>) -> Vec<Value> {
    let log = Arc::new(Mutex::new(Vec::new()));
    let server = Server::new(token, records, log.clone());
    let result = run_push_with(&serve(server), vault, &mut |_| {}, &PushOptions::default()).unwrap();
    assert!(
        result
            .entries
            .iter()
            .all(|e| e.outcome.as_ref().is_none_or(|o| o.succeeded)),
        "{result:?}"
    );
    let state = read_clone_state(vault).unwrap().unwrap();
    assert!(!state.folders.as_ref().unwrap().contains_key(FOLDER));
    log.lock()
        .unwrap()
        .iter()
        .filter(|(path, _)| path.contains("/records/modify"))
        .flat_map(|(_, body)| body["operations"].as_array().unwrap().clone())
        .filter(|op| op["operationType"] == "update")
        .collect()
}

#[test]
fn moving_a_note_out_updates_parent_and_allows_deleting_the_folder() {
    let dir = icloud_session::temp::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let (token, records) = clone_with_note_in_private(&vault, &CloneOptions::default());

    std::fs::rename(vault.join("Private/Test Note.md"), vault.join("Test Note.md")).unwrap();
    std::fs::remove_dir(vault.join("Private")).unwrap();

    let updates = push_and_assert_folder_deleted(&vault, token, records);
    assert_eq!(updates.len(), 1, "{updates:?}");
    assert_eq!(
        updates[0]["record"]["parent"],
        json!({ "recordName": "DefaultFolder-CloudKit" })
    );
}

#[test]
fn moving_and_retitling_a_note_out_keeps_the_new_parent() {
    let dir = icloud_session::temp::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let options = CloneOptions {
        filename_as_title: true,
        ..CloneOptions::default()
    };
    let (token, records) = clone_with_note_in_private(&vault, &options);

    std::fs::rename(vault.join("Private/Test Note.md"), vault.join("Renamed Note.md")).unwrap();
    std::fs::remove_dir(vault.join("Private")).unwrap();

    let updates = push_and_assert_folder_deleted(&vault, token, records);
    assert!(updates.len() >= 2, "expected move + retitle updates: {updates:?}");
    for op in updates {
        assert_eq!(
            op["record"]["parent"],
            json!({ "recordName": "DefaultFolder-CloudKit" })
        );
    }
}

#[test]
fn trashing_a_note_updates_parent_and_allows_deleting_the_folder() {
    let dir = icloud_session::temp::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let (token, records) = clone_with_note_in_private(&vault, &CloneOptions::default());

    std::fs::remove_file(vault.join("Private/Test Note.md")).unwrap();
    std::fs::remove_dir(vault.join("Private")).unwrap();

    let updates = push_and_assert_folder_deleted(&vault, token, records);
    assert_eq!(updates.len(), 1, "{updates:?}");
    assert_eq!(
        updates[0]["record"]["parent"],
        json!({ "recordName": "TrashFolder-CloudKit" })
    );
}

/// Builds before 0.20 moved and trashed notes without their `parent`, which
/// still names the folder they left: the push corrects it, and only it, so
/// iCloud lets the folder go.
#[test]
fn notes_that_left_the_folder_with_a_stale_parent_do_not_keep_it() {
    for edited in [false, true] {
        let dir = icloud_session::temp::tempdir().unwrap();
        let vault = dir.path().join("vault");
        let mut trashed = skipped_note("TRASHED-1", "Note");
        trashed["fields"]["Folder"]["value"]["recordName"] = json!("TrashFolder-CloudKit");
        trashed["fields"]["TextDataEncrypted"] = json!({ "value": "bm90IGEgbm90ZQ==", "type": "ENCRYPTED_BYTES" });
        trashed["parent"] = json!({ "recordName": FOLDER });
        let (mut c, _) = clone_with(&[trashed]);
        let records = c.interactions[0].response.body.as_mut().unwrap()["zones"][0]["records"]
            .as_array_mut()
            .unwrap();
        let note = records
            .iter_mut()
            .find(|r| r["recordType"] == "Note" && r["recordName"] != "TRASHED-1")
            .unwrap();
        note["parent"] = json!({ "recordName": FOLDER });
        let note = note["recordName"].as_str().unwrap().to_owned();
        let records = records.clone();
        run_clone_with(
            &replay(c, vault.with_extension("clone.json")),
            &vault,
            &mut NoProgress,
            &CloneOptions::default(),
        )
        .unwrap();
        let token = read_clone_state(&vault).unwrap().unwrap().sync_token.unwrap();
        std::fs::remove_dir(vault.join("Private")).unwrap();
        if edited {
            // Its edit goes up first, in the same push, and changes its tag.
            let file = vault.join("Test Note.md");
            let text = std::fs::read_to_string(&file).unwrap();
            std::fs::write(&file, format!("{}\nOne more line\n", text.trim_end())).unwrap();
        }

        let updates = push_and_assert_folder_deleted(&vault, token, records);
        let reparented: Vec<_> = updates
            .iter()
            .filter(|op| op["record"]["fields"] == json!({}))
            .map(|op| (&op["record"]["recordName"], &op["record"]["parent"]["recordName"]))
            .collect();
        assert_eq!(updates.len(), 2 + usize::from(edited), "{updates:?}");
        assert_eq!(reparented.len(), 2, "{updates:?}");
        assert!(reparented.contains(&(&json!(note), &json!("DefaultFolder-CloudKit"))));
        assert!(reparented.contains(&(&json!("TRASHED-1"), &json!("TrashFolder-CloudKit"))));
        // Tracked at the version this push made, not one to pull again.
        let sent = updates
            .iter()
            .rfind(|op| op["record"]["recordName"] == json!(note))
            .unwrap();
        let sent = sent["record"]["recordChangeTag"].as_str().unwrap();
        let state = read_clone_state(&vault).unwrap().unwrap();
        assert_eq!(state.notes[&note].record_change_tag, format!("{sent}-u"));
    }
}
