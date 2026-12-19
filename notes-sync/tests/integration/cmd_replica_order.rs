//! The one-time repair of notes an earlier version left with their replica
//! table out of order.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use icloud_notes_sync::cloudkit::{CkError, Database, Transport};
use icloud_notes_sync::cmd::NoProgress;
use icloud_notes_sync::cmd::remote::{Connector, FnConnector, Remote};
use icloud_notes_sync::cmd::sync::run_sync_with;
use icloud_notes_sync::doc::document::{
    ApplyTextEditOptions, NoteDocument, apply_text_edit, encode_note_document, parse_note_document, replicas_in_order,
};
use icloud_notes_sync::doc::text::{compress_note_document, decompress_note_document};
use icloud_notes_sync::js::{base64_decode, base64_encode};
use icloud_notes_sync::vault::state::{TrashedEntry, write_clone_state};
use serde_json::{Value, json};

use crate::cmd_push_attach::{NOTE, NOTE_FILE, Server, cloned_vault, reference, serve, state};
use crate::common;

const LEFT: &str = "replicaOrderLeft";

fn document(server: &Server, name: &str) -> NoteDocument {
    let record = server.record(name).unwrap();
    let text = record["fields"]["TextDataEncrypted"]["value"].as_str().unwrap();
    parse_note_document(&decompress_note_document(&base64_decode(text)).unwrap()).unwrap()
}

/// `name` as 0.21 left it: edited by a replica that sorts first and is last
/// in the table.
fn put_out_of_order(server: &Server, name: &str) {
    let mut doc = document(server, name);
    let text = format!("{}!", doc.text);
    apply_text_edit(&mut doc, &text, &ApplyTextEditOptions { replica_id: [0; 16] }).unwrap();
    let last = doc.replicas.len() as u32;
    for run in &mut doc.runs {
        for id in [&mut run.coord, &mut run.anchor] {
            id.replica = match id.replica {
                0 => 0,
                1 => last,
                n => n - 1,
            };
        }
    }
    doc.replicas.rotate_left(1);
    let value = base64_encode(&compress_note_document(&encode_note_document(&doc).unwrap()));
    let mut records = server.records.lock().unwrap();
    let record = records.iter_mut().find(|r| r["recordName"] == name).unwrap();
    record["fields"]["TextDataEncrypted"]["value"] = json!(value);
    record["recordChangeTag"] = json!("left-by-0.21");
}

fn set_up() -> (icloud_session::temp::TempDir, PathBuf, Arc<Server>) {
    let dir = icloud_session::temp::tempdir().unwrap();
    let vault = cloned_vault(dir.path());
    let server = Arc::new(Server::with_note());
    put_out_of_order(&server, NOTE);
    assert!(!replicas_in_order(&document(&server, NOTE)));
    (dir, vault, server)
}

/// Syncs, and answers what it has to say.
fn sync(connector: &dyn Connector, vault: &Path) -> Vec<String> {
    let outcome = run_sync_with(connector, vault, &mut NoProgress, &mut |_| {}, &Default::default());
    assert_eq!(outcome.exit_code(), 0);
    let notices = outcome.push.unwrap().notices;
    notices.into_iter().map(|notice| notice.message).collect()
}

const REPAIRED: &str = "Repaired 1 note that could stop Notes syncing on an iPhone, iPad or Mac; the text is unchanged";

#[test]
fn a_note_left_out_of_order_is_sent_again_once_with_nothing_else_changed() {
    let (_dir, vault, server) = set_up();
    let before = document(&server, NOTE);
    assert_eq!(sync(&serve(&server), &vault), [REPAIRED]);

    let requests = server.posts_to("/records/modify");
    assert_eq!(requests.len(), 1);
    let sent = &requests[0]["operations"][0]["record"];
    let fields: Vec<&String> = sent["fields"].as_object().unwrap().keys().collect();
    assert_eq!(fields, ["TextDataEncrypted"]);
    let after = document(&server, NOTE);
    assert!(replicas_in_order(&after));
    assert_eq!(
        (&after.text, &after.attribute_runs),
        (&before.text, &before.attribute_runs)
    );
    let state = state(&vault);
    assert_eq!(
        state.notes[NOTE].record_change_tag,
        server.record(NOTE).unwrap()["recordChangeTag"]
    );
    assert_eq!(state.extra[LEFT], json!([]));
    assert!(
        common::read(&vault, NOTE_FILE).contains('!'),
        "the file is what the pull made it"
    );

    // Once: the next sync neither looks nor sends.
    let lookups = server.posts_to("/records/lookup").len();
    assert_eq!(sync(&serve(&server), &vault), Vec::<String>::new());
    assert_eq!(server.posts_to("/records/lookup").len(), lookups);
    assert_eq!(server.posts_to("/records/modify").len(), 1);
}

#[test]
fn a_vault_with_every_note_in_order_sends_nothing() {
    let dir = icloud_session::temp::tempdir().unwrap();
    let vault = cloned_vault(dir.path());
    let server = Arc::new(Server::with_note());
    assert_eq!(sync(&serve(&server), &vault), Vec::<String>::new());
    assert!(server.posts_to("/records/modify").is_empty());
    assert_eq!(state(&vault).extra[LEFT], json!([]));
}

/// Notes deleted here are repaired in Recently Deleted too, each once (one
/// put back since is a note like the others).
#[test]
fn a_note_in_recently_deleted_is_repaired_too() {
    let (_dir, vault, server) = set_up();
    const TRASHED: &str = "E0000000-0000-4000-8000-00000000000A";
    const PUT_BACK: &str = "E0000000-0000-4000-8000-00000000000B";
    let mut known = state(&vault);
    for (name, folder) in [(TRASHED, "TrashFolder-CloudKit"), (PUT_BACK, "DefaultFolder-CloudKit")] {
        let mut record = server.record(NOTE).unwrap();
        record["recordName"] = json!(name);
        record["fields"]["Folder"] = json!({ "value": reference(folder), "type": "REFERENCE" });
        server.records.lock().unwrap().push(record);
        let entry = TrashedEntry {
            file: "Gone.md".into(),
            trashed_at: 1,
        };
        known.trashed.get_or_insert_default().insert(name.into(), entry);
    }
    write_clone_state(&vault, &known).unwrap();
    assert_eq!(sync(&serve(&server), &vault), [REPAIRED.replace("1 note", "3 notes")]);
    assert!(!state(&vault).notes.contains_key(TRASHED));
    assert!(
        [NOTE, TRASHED, PUT_BACK]
            .iter()
            .all(|name| replicas_in_order(&document(&server, name)))
    );
}

/// The server, with its next answer to `records/modify` a refusal.
struct Refusing {
    server: Arc<Server>,
    code: Rc<Cell<Option<&'static str>>>,
}

impl Transport for Refusing {
    fn post_json(&self, path: &str, body: &Value) -> Result<Value, CkError> {
        if path.contains("/records/modify")
            && let Some(code) = self.code.take()
        {
            let name = &body["operations"][0]["record"]["recordName"];
            return Ok(json!({ "records": [{ "recordName": name, "serverErrorCode": code }] }));
        }
        self.server.post_json(path, body)
    }

    fn download(&self, url: &str, dest: &Path) -> Result<u64, CkError> {
        self.server.download(url, dest)
    }
}

fn refusing_once(server: &Arc<Server>, code: &'static str) -> impl Connector + use<> {
    let (server, code) = (server.clone(), Rc::new(Cell::new(Some(code))));
    let account = RefCell::new(serve(&server).connect().unwrap().account);
    FnConnector(move || -> Result<Remote, _> {
        Ok(Remote {
            db: Database::new(Box::new(Refusing {
                server: server.clone(),
                code: code.clone(),
            })),
            account: account.borrow().clone(),
        })
    })
}

/// Changed in iCloud between the look and the send: left for the next sync.
/// Refused for good (a note shared to read only): left alone.
#[test]
fn a_conflict_is_tried_again_and_a_refusal_is_not() {
    for (code, again) in [("CONFLICT", true), ("ACCESS_DENIED", false)] {
        let (_dir, vault, server) = set_up();
        let connector = refusing_once(&server, code);
        assert_eq!(sync(&connector, &vault), Vec::<String>::new(), "{code}");
        assert!(!replicas_in_order(&document(&server, NOTE)));
        let left = if again { json!([NOTE]) } else { json!([]) };
        assert_eq!(state(&vault).extra[LEFT], left, "{code}");
        let says = sync(&connector, &vault);
        assert_eq!(says.len(), usize::from(again), "{code}: {says:?}");
        assert_eq!(replicas_in_order(&document(&server, NOTE)), again, "{code}");
    }
}
