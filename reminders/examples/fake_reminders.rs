//! A fake iCloud Reminders (CloudKit) server, for running the app and the
//! command line without an Apple account.
//!
//!     cargo run -p icloud-reminders --example fake_reminders   # 127.0.0.1:8765
//!     ICLOUD_SESSION_MOCK=1 cargo run -p icloud-reminders --bin icloud-reminders-app   # the app
//!
//! It holds the `Reminders` zone in memory, seeded with two lists and a few
//! reminders due around now, and answers the four calls the app makes as
//! CloudKit web services do: `changes/zone` (by sync token, paged, with
//! `moreComing`), `records/lookup`, and `records/modify` (partial updates,
//! change tags, `CONFLICT`, atomic batches). Lists are made, renamed and
//! deleted the same way as reminders (a create, an update of `Name`, an
//! update to `Deleted = 1`), and a list's `Name` is refused without
//! `isEncrypted`, as Skykeep found CloudKit does (see `src/model.rs`). A
//! list shared with other people carries a `share` ([`State::share`]).
//! The shared database holds the zones other people shared with the account
//! ([`State::shared_with_me`]), by owner: `changes/database` lists them,
//! `changes/zone` and `records/lookup` read one (`ZONE_NOT_FOUND` once it is
//! unshared), and `records/modify` writes one as the account's own zone is
//! written, unless its owner shared it view-only ([`State::view_only`]):
//! `ACCESS_DENIED` then. Those requests are recorded as `shared/<op>`.
//! Every request is recorded: `GET /fake/requests` lists them. `/fake/sign-out`
//! signs the account out, until the app's Sign In (`/mock/reauthenticate`).
//! A write of a reminder whose title starts with `Slow` is applied at once
//! and answered [`SLOW_WRITE`] later, saying so on stderr: for a QA script
//! to close the window while a write is on its way (dev/qa/close.jsonl).

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};

use icloud_reminders::cloudkit::{DB_PATH, SHARED_DB_PATH};

#[derive(Clone)]
struct Stored {
    seq: u64,
    record: Value,
}

#[derive(Default)]
struct Zone {
    /// By recordName; `seq` orders changes (the sync token is a seq).
    records: BTreeMap<String, Stored>,
    seq: u64,
}

/// How late a write of a `Slow …` reminder is answered: long enough for a
/// QA script to close the window under it, and well within the five seconds
/// omui's QA gives an app that should end by itself.
pub const SLOW_WRITE: std::time::Duration = std::time::Duration::from_millis(1500);

/// Whether `sent`, a records/modify, writes a reminder titled `Slow …`.
fn is_slow(sent: &Value) -> bool {
    let ops = sent["operations"].as_array().cloned().unwrap_or_default();
    ops.iter().any(|op| {
        op.pointer("/record/fields/TitleDocument/value")
            .and_then(Value::as_str)
            .and_then(|b64| icloud_reminders::topotext::decode(b64).ok())
            .is_some_and(|title| title.starts_with("Slow"))
    })
}

/// One server's state.
#[derive(Default)]
pub struct State {
    zone: Mutex<Zone>,
    /// The zones others shared with the account, by `ownerRecordName`.
    shared: Mutex<BTreeMap<String, Zone>>,
    /// Owners whose zone changes/database lists but which is gone when read
    /// (`ZONE_NOT_FOUND`): unshared between the two calls.
    listed_gone: Mutex<Vec<String>>,
    /// Owners who shared their zone view-only: a write is `ACCESS_DENIED`.
    view_only: Mutex<Vec<String>>,
    /// Answer every shared-database call with a server error.
    pub shared_fails: Mutex<bool>,
    /// Answer every shared zone's changes/zone with a page that says more is
    /// coming, and never anything else.
    pub shared_endless: Mutex<Option<Endless>>,
    requests: Mutex<Vec<Value>>,
    /// Answer 421 to everything: a signed-out account.
    pub signed_out: Mutex<bool>,
    /// Records per changes/zone page (0: as many as asked for).
    pub page: Mutex<usize>,
    /// The records/modify with this number (the first is 1) is applied and
    /// then not answered while this stays set: a write whose answer is late
    /// or lost.
    pub hold_modify: Mutex<Option<usize>>,
}

/// How the pages of [`State::shared_endless`] go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endless {
    /// Each with a new token.
    NewToken,
    /// Each with the token it was asked from.
    SameToken,
}

/// A changes/zone page with nothing in it that says more is coming.
fn endless_page(sent: &Value, endless: Endless) -> Value {
    let zone = &sent["zones"][0];
    let asked = zone.get("syncToken").and_then(Value::as_str).unwrap_or("endless-0");
    let token = match endless {
        Endless::SameToken => asked.to_owned(),
        Endless::NewToken => {
            let n: u64 = asked.trim_start_matches("endless-").parse().unwrap_or(0);
            format!("endless-{}", n + 1)
        }
    };
    json!({ "zones": [{ "zoneID": zone["zoneID"], "syncToken": token, "moreComing": true, "records": [] }] })
}

fn doc(text: &str) -> Value {
    json!({ "type": "ENCRYPTED_BYTES", "value": icloud_reminders::topotext::encode(text) })
}

fn int(v: i64) -> Value {
    json!({ "type": "INT64", "value": v })
}

fn list_ref(id: &str) -> Value {
    json!({ "type": "REFERENCE", "value": { "recordName": id, "action": "VALIDATE" } })
}

impl State {
    /// Two lists, "Reminders" and "Groceries", and reminders due a little
    /// before and after `now_ms` (Unix ms), as the iPhone would hold them:
    /// floating wall-clock due dates in `zone`'s local time.
    pub fn seeded(now_ms: i64, local_offset_ms: i64) -> State {
        let s = State::default();
        let wall = |offset_ms: i64| now_ms + local_offset_ms + offset_ms;
        let minute = 60_000;
        s.put(list(
            "List/LIST-REMINDERS",
            "Reminders",
            &["REM-CALL", "REM-PASSPORT"],
            "#007AFF",
        ));
        s.put(list(
            "List/LIST-GROCERIES",
            "Groceries",
            &["REM-MILK", "REM-EGGS"],
            "#FF9500",
        ));
        s.put(reminder(
            "REM-MILK",
            "List/LIST-GROCERIES",
            "Milk",
            "Oat, 2 cartons",
            Some(wall(-minute)),
            now_ms - 60 * minute,
        ));
        s.put(reminder(
            "REM-EGGS",
            "List/LIST-GROCERIES",
            "Eggs",
            "",
            None,
            now_ms - 60 * minute,
        ));
        s.put(reminder(
            "REM-CALL",
            "List/LIST-REMINDERS",
            "Call the dentist",
            "",
            Some(wall(90 * minute)),
            now_ms - 60 * minute,
        ));
        s.put(reminder(
            "REM-PASSPORT",
            "List/LIST-REMINDERS",
            "Renew passport",
            "Photos first",
            Some(wall(3 * 24 * 60 * minute)),
            now_ms - 60 * minute,
        ));
        let mut done = reminder(
            "REM-PAINT",
            "List/LIST-REMINDERS",
            "Buy paint",
            "",
            None,
            now_ms - 120 * minute,
        );
        done["fields"]["Completed"] = int(1);
        done["fields"]["CompletionDate"] = json!({ "type": "TIMESTAMP", "value": now_ms - 100 * minute });
        s.put(done);
        s
    }

    /// Stores (or replaces) a record as a change.
    pub fn put(&self, mut record: Value) {
        let mut z = self.zone.lock().unwrap();
        z.seq += 1;
        record["recordChangeTag"] = json!(format!("tag-{}", z.seq));
        let name = record["recordName"].as_str().unwrap().to_owned();
        let seq = z.seq;
        z.records.insert(name, Stored { seq, record });
    }

    /// Removes a record for good, as emptying Recently Deleted does: a
    /// lookup or an update then answers `NOT_FOUND`.
    pub fn purge(&self, name: &str) {
        self.zone.lock().unwrap().records.remove(name);
    }

    /// Shares a list with other people, as the phone's Share List does: the
    /// record gets a `share`, the CKShare's name.
    #[allow(dead_code)] // The tests share lists; the example does not.
    pub fn share(&self, name: &str) {
        let mut record = self.record(name).expect("a record to share");
        record["share"] = json!({ "recordName": format!("Share-{name}"), "zoneID": { "zoneName": "Reminders" } });
        self.put(record);
    }

    /// Someone else (`owner`) shares their `Reminders` zone with the account,
    /// holding `records` (as [`list`] and [`reminder`] make them).
    #[allow(dead_code)] // The tests share zones; the example does not.
    pub fn shared_with_me(&self, owner: &str, records: Vec<Value>) {
        let mut shared = self.shared.lock().unwrap();
        let zone = shared.entry(owner.to_owned()).or_default();
        for mut record in records {
            zone.seq += 1;
            record["recordChangeTag"] = json!(format!("tag-{}", zone.seq));
            let name = record["recordName"].as_str().unwrap().to_owned();
            let seq = zone.seq;
            zone.records.insert(name, Stored { seq, record });
        }
    }

    /// `owner` lets the account only view what they shared.
    #[allow(dead_code)] // The tests use it; the example does not.
    pub fn view_only(&self, owner: &str) {
        self.view_only.lock().unwrap().push(owner.to_owned());
    }

    /// A record of the zone `owner` shared, as the server holds it now.
    #[allow(dead_code)] // The tests read them; the example does not.
    pub fn shared_record(&self, owner: &str, name: &str) -> Option<Value> {
        let shared = self.shared.lock().unwrap();
        shared.get(owner)?.records.get(name).map(|s| s.record.clone())
    }

    /// A records/modify to a shared zone, by the owner its `zoneID` names.
    fn modify_shared(&self, sent: &Value) -> Value {
        let zone_id = &sent["zoneID"];
        let owner = zone_id["ownerRecordName"].as_str().unwrap_or("");
        let mut shared = self.shared.lock().unwrap();
        let Some(z) = shared.get_mut(owner) else {
            return json!({ "zoneID": zone_id, "serverErrorCode": "ZONE_NOT_FOUND", "reason": "zone not found" });
        };
        if self.view_only.lock().unwrap().iter().any(|o| o == owner) {
            let records: Vec<Value> = sent["operations"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|op| {
                    json!({
                        "recordName": op["record"]["recordName"],
                        "serverErrorCode": "ACCESS_DENIED",
                        "reason": "WRITE operation not permitted",
                    })
                })
                .collect();
            return json!({ "records": records });
        }
        modify_in(z, sent)
    }

    /// `owner` stops sharing their zone with the account.
    #[allow(dead_code)] // The tests unshare zones; the example does not.
    pub fn unshared(&self, owner: &str) {
        self.shared.lock().unwrap().remove(owner);
    }

    /// `owner`'s zone is listed but gone when read (see [`State::listed_gone`]).
    #[allow(dead_code)] // The tests use it; the example does not.
    pub fn listed_but_gone(&self, owner: &str) {
        self.listed_gone.lock().unwrap().push(owner.to_owned());
    }

    /// A record as the server holds it now.
    pub fn record(&self, name: &str) -> Option<Value> {
        self.zone.lock().unwrap().records.get(name).map(|s| s.record.clone())
    }

    /// Every record as the server holds it now.
    #[allow(dead_code)] // The tests read them; the example does not.
    pub fn records(&self) -> Vec<Value> {
        self.zone
            .lock()
            .unwrap()
            .records
            .values()
            .map(|s| s.record.clone())
            .collect()
    }

    /// Every request, oldest first: `{"op": "changes/zone", "body": ...}`.
    pub fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }

    fn changes(&self, sent: &Value) -> Value {
        let z = self.zone.lock().unwrap();
        self.changes_in(&z, sent)
    }

    /// The shared database's changes/database: every zone shared with the
    /// account (the token is not read: the listing is always whole).
    fn shared_zones(&self) -> Value {
        let mut owners: Vec<String> = self.shared.lock().unwrap().keys().cloned().collect();
        owners.extend(self.listed_gone.lock().unwrap().iter().cloned());
        let zones: Vec<Value> = owners
            .iter()
            .map(|owner| json!({ "zoneID": { "zoneName": "Reminders", "ownerRecordName": owner, "zoneType": "REGULAR_CUSTOM_ZONE" } }))
            .collect();
        json!({ "zones": zones, "syncToken": "db-tok", "moreComing": false })
    }

    /// A shared zone's answer to `sent`, by the owner its `zoneID` names; a
    /// zone no longer shared is `ZONE_NOT_FOUND`.
    fn in_shared(&self, sent: &Value, zone_id: &Value, f: impl FnOnce(&Zone) -> Value) -> Value {
        let shared = self.shared.lock().unwrap();
        match zone_id["ownerRecordName"].as_str().and_then(|o| shared.get(o)) {
            Some(z) => f(z),
            None => {
                let refused =
                    json!({ "zoneID": zone_id, "serverErrorCode": "ZONE_NOT_FOUND", "reason": "zone not found" });
                if sent.get("zones").is_some() {
                    json!({ "zones": [refused] })
                } else {
                    refused
                }
            }
        }
    }

    fn changes_in(&self, z: &Zone, sent: &Value) -> Value {
        let zone_req = &sent["zones"][0];
        let types: Vec<&str> = zone_req["desiredRecordTypes"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let since = match zone_req.get("syncToken").and_then(Value::as_str) {
            None => 0,
            Some(t) => match t.strip_prefix("tok-").and_then(|n| n.parse().ok()) {
                Some(n) => n,
                // Apple answers an expired token with CHANGE_TOKEN_EXPIRED and
                // one it can't parse with BAD_REQUEST.
                None if t.starts_with("garbled") => {
                    return json!({ "zones": [{
                        "zoneID": zone_req["zoneID"],
                        "serverErrorCode": "BAD_REQUEST",
                        "reason": "Unknown sync continuation type",
                    }] });
                }
                None => {
                    return json!({ "zones": [{
                        "zoneID": zone_req["zoneID"],
                        "serverErrorCode": "CHANGE_TOKEN_EXPIRED",
                        "reason": "the sync token is not valid any more",
                    }] });
                }
            },
        };
        let limit = sent["resultsLimit"].as_u64().unwrap_or(200) as usize;
        let page = match *self.page.lock().unwrap() {
            0 => limit,
            n => n.min(limit),
        };
        let mut changed: Vec<&Stored> = z
            .records
            .values()
            .filter(|s| s.seq > since)
            .filter(|s| {
                let t = s.record["recordType"].as_str().unwrap_or("");
                // Tombstones carry no type; they go to every stream.
                types.is_empty() || t.is_empty() || types.contains(&t)
            })
            .collect();
        changed.sort_by_key(|s| s.seq);
        let more = changed.len() > page;
        changed.truncate(page);
        // Up to the last record sent; everything, when nothing is left.
        let token = if more {
            changed.last().map_or(since, |s| s.seq)
        } else {
            z.seq
        };
        json!({ "zones": [{
            "zoneID": zone_req["zoneID"],
            "syncToken": format!("tok-{token}"),
            "moreComing": more,
            "records": changed.iter().map(|s| s.record.clone()).collect::<Vec<_>>(),
        }] })
    }

    fn lookup(&self, sent: &Value) -> Value {
        let z = self.zone.lock().unwrap();
        lookup_in(&z, sent)
    }

    fn modify(&self, sent: &Value) -> Value {
        let mut z = self.zone.lock().unwrap();
        modify_in(&mut z, sent)
    }

    fn route(&self, path: &str, sent: &Value) -> (u16, Value) {
        let path = path.split('?').next().unwrap_or(path);
        if path == "/mock/reauthenticate" {
            *self.signed_out.lock().unwrap() = false;
            return (200, json!({ "ok": true }));
        }
        // An asset's download: the JSON its address spells out in hex.
        if let Some(hex) = path.strip_prefix("/fake/asset/") {
            let bytes: Vec<u8> = (0..hex.len() / 2)
                .filter_map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok())
                .collect();
            return (200, serde_json::from_slice(&bytes).unwrap_or(Value::Null));
        }
        if path == "/fake/requests" {
            return (200, json!(self.requests()));
        }
        if path == "/fake/sign-out" {
            *self.signed_out.lock().unwrap() = true;
            return (200, json!({ "ok": true }));
        }
        if *self.signed_out.lock().unwrap() {
            return (421, Value::Null);
        }
        if let Some(op) = path.strip_prefix(SHARED_DB_PATH).map(|p| p.trim_start_matches('/')) {
            self.requests
                .lock()
                .unwrap()
                .push(json!({ "op": format!("shared/{op}"), "body": sent }));
            if *self.shared_fails.lock().unwrap() {
                return (503, json!({ "error": "the shared database is unavailable" }));
            }
            return match op {
                "changes/database" => (200, self.shared_zones()),
                "changes/zone" => match *self.shared_endless.lock().unwrap() {
                    Some(endless) => (200, endless_page(sent, endless)),
                    None => (
                        200,
                        self.in_shared(sent, &sent["zones"][0]["zoneID"], |z| self.changes_in(z, sent)),
                    ),
                },
                "records/lookup" => (200, self.in_shared(sent, &sent["zoneID"], |z| lookup_in(z, sent))),
                "records/modify" => (200, self.modify_shared(sent)),
                _ => (404, json!({ "error": "not found" })),
            };
        }
        let Some(op) = path.strip_prefix(DB_PATH).map(|p| p.trim_start_matches('/')) else {
            return (404, json!({ "error": "not found" }));
        };
        self.requests.lock().unwrap().push(json!({ "op": op, "body": sent }));
        match op {
            "changes/zone" => (200, self.changes(sent)),
            "records/lookup" => (200, self.lookup(sent)),
            "records/modify" => {
                let number = self.requests().iter().filter(|r| r["op"] == "records/modify").count();
                let reply = self.modify(sent);
                if is_slow(sent) {
                    std::thread::sleep(SLOW_WRITE);
                    eprintln!("answered a slow write");
                }
                while *self.hold_modify.lock().unwrap() == Some(number) {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                (200, reply)
            }
            _ => (404, json!({ "error": "not found" })),
        }
    }
}

fn lookup_in(z: &Zone, sent: &Value) -> Value {
    {
        let records: Vec<Value> = sent["records"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| r["recordName"].as_str())
            .map(|name| match z.records.get(name) {
                Some(s) => s.record.clone(),
                None => json!({ "recordName": name, "serverErrorCode": "NOT_FOUND", "reason": "no such record" }),
            })
            .collect();
        json!({ "records": records })
    }
}

fn modify_in(z: &mut Zone, sent: &Value) -> Value {
    {
        let ops = sent["operations"].as_array().cloned().unwrap_or_default();
        // Check every operation first: an atomic batch applies all or none.
        let mut errors = Vec::new();
        for op in &ops {
            let rec = &op["record"];
            let name = rec["recordName"].as_str().unwrap_or("");
            let current = z.records.get(name);
            let error = match (op["operationType"].as_str(), current) {
                (Some("create"), Some(_)) => Some(("CONFLICT", "record exists")),
                (Some("create"), None) => None,
                (Some("update"), None) => Some(("NOT_FOUND", "no such record")),
                (Some("update"), Some(s)) if rec.get("recordChangeTag") != s.record.get("recordChangeTag") => {
                    Some(("CONFLICT", "oplock error"))
                }
                (Some("update"), Some(_)) => None,
                _ => Some(("BAD_REQUEST", "unsupported operation")),
            };
            // A list's name sent as plain STRING is taken for raw bytes.
            let name_field = rec.pointer("/fields/Name");
            let error = error.or_else(|| {
                (rec["recordType"] == "List" && name_field.is_some_and(|n| n["isEncrypted"] != true))
                    .then_some(("BAD_REQUEST", "byte values must be base64 encoded"))
            });
            errors.push(
                error.map(|(code, reason)| json!({ "recordName": name, "serverErrorCode": code, "reason": reason })),
            );
        }
        if errors.iter().any(Option::is_some) {
            let records: Vec<Value> = errors
                .into_iter()
                .zip(&ops)
                .map(|(e, op)| {
                    e.unwrap_or_else(
                        || json!({ "recordName": op["record"]["recordName"], "serverErrorCode": "ATOMIC_ERROR" }),
                    )
                })
                .collect();
            return json!({ "records": records });
        }
        let mut out = Vec::new();
        for op in ops {
            let rec = &op["record"];
            let name = rec["recordName"].as_str().unwrap_or("").to_owned();
            let mut stored = match z.records.get(&name) {
                Some(s) => s.record.clone(),
                None => json!({ "recordName": name, "recordType": rec["recordType"], "fields": {} }),
            };
            // An update writes only the fields it names.
            let fields = stored["fields"].as_object_mut().expect("fields");
            for (k, v) in rec["fields"].as_object().cloned().unwrap_or_default() {
                fields.insert(k, v);
            }
            z.seq += 1;
            stored["recordChangeTag"] = json!(format!("tag-{}", z.seq));
            // CloudKit's own record times, as every record carries them.
            let now = json!({ "timestamp": icloud_session::time::now_ms(), "userRecordName": "_fake" });
            if stored.get("created").is_none() {
                stored["created"] = now.clone();
            }
            stored["modified"] = now;
            let seq = z.seq;
            out.push(stored.clone());
            z.records.insert(name, Stored { seq, record: stored });
        }
        json!({ "records": out })
    }
}

/// A list record; `order` is its reminders' UUIDs.
pub fn list(id: &str, name: &str, order: &[&str], hex: &str) -> Value {
    let order = serde_json::to_string(order).unwrap();
    let color = json!({ "daHexString": hex }).to_string();
    json!({
        "recordName": id,
        "recordType": "List",
        "fields": {
            "Name": { "type": "STRING", "value": name },
            "Color": { "type": "STRING", "value": color },
            "Deleted": int(0),
            "ReminderIDs": { "type": "STRING", "value": order },
        },
    })
}

/// A reminder record; `due_wall` is the wall clock read as UTC (ms).
pub fn reminder(uuid: &str, list_id: &str, title: &str, notes: &str, due_wall: Option<i64>, modified_ms: i64) -> Value {
    let mut fields = Map::new();
    fields.insert("TitleDocument".into(), doc(title));
    fields.insert("NotesDocument".into(), doc(notes));
    fields.insert("List".into(), list_ref(list_id));
    fields.insert("Completed".into(), int(0));
    fields.insert("Deleted".into(), int(0));
    fields.insert("Flagged".into(), int(0));
    fields.insert("AllDay".into(), int(0));
    fields.insert("Priority".into(), int(0));
    fields.insert("AlarmIDs".into(), json!({ "type": "STRING_LIST", "value": [] }));
    fields.insert(
        "ResolutionTokenMap".into(),
        json!({ "type": "STRING", "value": r#"{"map":{"completed":{"counter":3,"modificationTime":1.0,"replicaID":"PHONE"}}}"# }),
    );
    if let Some(due) = due_wall {
        fields.insert("DueDate".into(), json!({ "type": "TIMESTAMP", "value": due }));
    }
    let at = json!({ "timestamp": modified_ms, "userRecordName": "_fake" });
    json!({
        "recordName": format!("Reminder/{uuid}"),
        "recordType": "Reminder",
        "fields": fields,
        "created": at,
        "modified": at,
    })
}

fn handle(mut request: icloud_session::test_http::Request, state: &State) -> std::io::Result<()> {
    let mut body = Vec::new();
    request.as_reader().read_to_end(&mut body)?;
    let sent: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let (status, reply) = state.route(request.url(), &sent);
    eprintln!(
        "{} {} -> {status}",
        request.method(),
        request.url().split('?').next().unwrap_or("")
    );
    let header = icloud_session::test_http::Header::from_bytes("Content-Type", "application/json").expect("header");
    let data = if reply.is_null() {
        Vec::new()
    } else {
        serde_json::to_vec(&reply)?
    };
    request.respond(
        icloud_session::test_http::Response::from_data(data)
            .with_status_code(status)
            .with_header(header),
    )
}

/// Serves requests on `listener` forever, one thread per request.
pub fn serve_with(listener: TcpListener, state: Arc<State>) -> std::io::Result<()> {
    let server = icloud_session::test_http::Server::from_listener(listener, None).map_err(std::io::Error::other)?;
    for request in server.incoming_requests() {
        let state = state.clone();
        std::thread::spawn(move || {
            if let Err(e) = handle(request, &state) {
                eprintln!("request failed: {e}");
            }
        });
    }
    Ok(())
}

#[allow(dead_code)] // cli/tests/reminders.rs and reminders_folder_model.rs include this file.
fn main() -> std::io::Result<()> {
    let addr = std::env::args().nth(1).unwrap_or_else(|| "127.0.0.1:8765".into());
    let listener = TcpListener::bind(&addr)?;
    let base = format!("http://{}", listener.local_addr()?);
    let local = icloud_reminders::due::local_zone().map_err(std::io::Error::other)?;
    let now = jiff::Timestamp::now();
    let offset_ms = i64::from(local.to_offset(now).seconds()) * 1000;
    eprintln!("Fake iCloud Reminders on {base}");
    eprintln!(
        "Run the app with: ICLOUD_SESSION_MOCK=1 ICLOUD_SESSION_MOCK_URL={base} cargo run -p icloud-reminders --bin icloud-reminders-app"
    );
    serve_with(listener, Arc::new(State::seeded(now.as_millisecond(), offset_ms)))
}
