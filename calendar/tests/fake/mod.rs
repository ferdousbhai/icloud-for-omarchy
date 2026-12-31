//! What the command line meets in the tests instead of icloud.com: a fake calendar web service on loopback, which
//! icloud-session's mock mode sends every request to. Made-up calendars, events and people only.
//! (From Cloud Calendar v0.5.0 `crates/cloud-calendar/tests/fakes/mod.rs`, its icloud.com half.)

use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub struct Req {
    pub method: String,
    /// The path as it was sent, still percent-encoded.
    pub path: String,
    pub query: HashMap<String, String>,
    pub body: Value,
}

/// The calendar web service: two calendars ("Home", writable; "Birthdays", read-only) and the
/// events in them, kept as `/ca/eventdetail` would hand them out.
pub struct Fake {
    pub url: String,
    pub log: Arc<Mutex<Vec<Req>>>,
    pub events: Arc<Mutex<HashMap<String, Value>>>,
    /// Signed out: every request is answered 421, which mock mode takes for a session that ended.
    pub signed_out: Arc<AtomicBool>,
    /// `/ca/eventdetail` hands out an etag the event no longer has, as when it changed elsewhere since.
    pub stale: Arc<AtomicBool>,
    /// `/ca/events` answers 200 with a body that is no calendar's.
    pub no_events: Arc<AtomicBool>,
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                out.push(u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap(), 16).unwrap());
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap()
}

/// An event of the "home" calendar as icloud.com keeps it, its wall-clock times in London's zone.
pub fn event(guid: &str, title: &str, start: Value, end: Value, extra: Value) -> Value {
    let mut e = json!({"guid": guid, "pGuid": "home", "title": title, "startDate": start, "endDate": end, "etag": format!("C={guid}@U=1"), "allDay": false, "tz": "Europe/London"});
    e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    e
}

pub fn seed_events() -> HashMap<String, Value> {
    HashMap::from([
        (
            "dentist".into(),
            event(
                "dentist",
                "Dentist",
                json!([20261014, 2026, 10, 14, 10, 0, 600]),
                json!([20261014, 2026, 10, 14, 11, 0, 780]),
                json!({"location": "Main St", "description": "bring forms"}),
            ),
        ),
        (
            "standup".into(),
            event(
                "standup",
                "Standup",
                json!([20261013, 2026, 10, 13, 9, 0, 540]),
                json!([20261013, 2026, 10, 13, 9, 15, 885]),
                json!({"recurrence": "standup*MME-RID"}),
            ),
        ),
        (
            "trip".into(),
            event(
                "trip",
                "Trip",
                json!([20261016, 2026, 10, 16, 0, 0, 0]),
                json!([20261018, 2026, 10, 18, 0, 0, 1440]),
                json!({"allDay": true, "tz": null}),
            ),
        ),
    ])
}

/// Starts the fake on a port of its own; its thread ends with the test's process.
pub fn start() -> Fake {
    let server = icloud_session::test_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr().to_ip().unwrap());
    let fake = Fake {
        url,
        log: Arc::default(),
        events: Arc::new(Mutex::new(seed_events())),
        signed_out: Arc::default(),
        stale: Arc::default(),
        no_events: Arc::default(),
    };
    let (log, events, signed_out, stale, no_events) = (
        fake.log.clone(),
        fake.events.clone(),
        fake.signed_out.clone(),
        fake.stale.clone(),
        fake.no_events.clone(),
    );
    std::thread::spawn(move || {
        for mut request in server.incoming_requests() {
            let mut body = Vec::new();
            let _ = request.as_reader().read_to_end(&mut body);
            let target = request.url().to_string();
            let (path, q) = target.split_once('?').unwrap_or((&target, ""));
            let req = Req {
                method: request.method().as_str().to_string(),
                path: path.to_string(),
                query: q
                    .split('&')
                    .filter_map(|kv| kv.split_once('='))
                    .map(|(k, v)| (k.to_string(), decode(v)))
                    .collect(),
                body: serde_json::from_slice(&body).unwrap_or(Value::Null),
            };
            log.lock().unwrap().push(req.clone());
            let (status, reply) = if signed_out.load(Ordering::SeqCst) {
                (421, json!({}))
            } else if path == "/ca/events" && no_events.load(Ordering::SeqCst) {
                (200, json!({"status": "maintenance"}))
            } else {
                handle(&req, &events, stale.load(Ordering::SeqCst))
            };
            let header = icloud_session::test_http::Header::from_bytes("Content-Type", "application/json").unwrap();
            let _ = request.respond(
                icloud_session::test_http::Response::from_string(reply.to_string())
                    .with_status_code(status)
                    .with_header(header),
            );
        }
    });
    fake
}

fn handle(req: &Req, events: &Mutex<HashMap<String, Value>>, stale: bool) -> (u16, Value) {
    // What the session adds to every request to an icloud.com host (mock mode's own values).
    if req.query.get("dsid").map(String::as_str) != Some("mock")
        || req.query.get("clientId").map(String::as_str) != Some("mock")
    {
        return (400, json!({"error": "no client parameters"}));
    }
    let mut events = events.lock().unwrap();
    // Each segment is one guid, whatever it holds.
    let parts: Vec<String> = req.path.trim_start_matches("/ca/").split('/').map(decode).collect();
    let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
    match (req.method.as_str(), parts.as_slice()) {
        ("GET", ["allcollections"]) => (
            200,
            json!({"Collection": [
                {"guid": "home", "title": "Home", "color": "#FF2968", "readOnly": false, "ctag": "FT=-@RU=home@S=7"},
                {"guid": "birthdays", "title": "Birthdays", "color": "#8E8E93", "readOnly": true, "ctag": "FT=-@RU=b@S=1"},
            ]}),
        ),
        ("GET", ["events"]) => {
            let mut list: Vec<Value> = events.values().cloned().collect();
            list.sort_by_key(|e| e["guid"].as_str().unwrap().to_string());
            (200, json!({"Event": list}))
        }
        ("GET", ["eventdetail", _, guid]) => match events.get(*guid) {
            // As icloud.com answers: the event, and beside it every alarm, invitee and rule the answer names, each
            // with the guid of the event it is of (a rule with its series').
            Some(e) => {
                let mut e = e.clone();
                // An event's alarms: 30 minutes before, or the measurements a test gave it in `_alarms` (none, when
                // that is empty); beside them always one of another event's, which is not this one's.
                let measurements = match e.as_object_mut().unwrap().remove("_alarms") {
                    Some(list) => list.as_array().unwrap().clone(),
                    None => {
                        vec![json!({"before": true, "weeks": 0, "days": 0, "hours": 0, "minutes": 30, "seconds": 0})]
                    }
                };
                let mut alarms: Vec<Value> = measurements
                    .into_iter()
                    .enumerate()
                    .map(|(i, m)| json!({"guid": format!("{guid}:a{}", i + 1), "pGuid": guid, "messageType": "message", "measurement": m}))
                    .collect();
                alarms.push(json!({"guid": "other:a1", "pGuid": "other", "messageType": "message",
                    "measurement": {"before": true, "weeks": 1, "days": 0, "hours": 0, "minutes": 0, "seconds": 0}}));
                if stale {
                    e["etag"] = json!("C=old@U=0");
                }
                (
                    200,
                    json!({
                        "Event": [e],
                        "Alarm": alarms,
                        "Invitee": [
                            {"guid": format!("{guid}:mira"), "pGuid": guid, "commonName": "Mira Okafor", "email": "mira@example.com",
                             "inviteeStatus": "ACCEPTED", "isOrganizer": true, "isMe": true},
                            {"guid": format!("{guid}:sam"), "pGuid": guid, "commonName": "", "email": "sam@example.com",
                             "inviteeStatus": "NEEDS-ACTION", "isOrganizer": false, "role": "REQ-PARTICIPANT"},
                            {"guid": "other:eve", "pGuid": "other", "commonName": "Eve", "email": "eve@example.com",
                             "inviteeStatus": "DECLINED", "isOrganizer": false},
                        ],
                        "Recurrence": [
                            {"guid": "standup*MME-RID", "pGuid": "standup", "freq": "weekly", "interval": 1, "weekStart": "MO",
                             "localizedRecurrenceRuleDisplayString": "Repeats every week"},
                            {"guid": "other*MME-RID", "pGuid": "other", "freq": "daily", "interval": 1},
                        ],
                    }),
                )
            }
            None => (404, json!({})),
        },
        ("POST", ["events", _, guid]) => {
            let current = events.get(*guid).cloned();
            match req.query.get("methodOverride").map(String::as_str) {
                None => {
                    if current.is_some() {
                        return (409, json!({}));
                    }
                    let mut e = req.body["Event"].clone();
                    e["etag"] = json!(format!("C={guid}@U=1"));
                    events.insert(guid.to_string(), e);
                    (200, json!({"Event": [], "ChangeSet": {}}))
                }
                Some(m @ ("PUT" | "DELETE")) => {
                    let Some(cur) = current else { return (404, json!({})) };
                    if req.query.get("ifMatch") != cur["etag"].as_str().map(str::to_string).as_ref() {
                        return (412, json!({}));
                    }
                    if m == "DELETE" {
                        events.remove(*guid);
                    } else {
                        let mut e = req.body["Event"].clone();
                        e["etag"] = json!(format!("C={guid}@U=2"));
                        events.insert(guid.to_string(), e);
                    }
                    (200, json!({}))
                }
                Some(_) => (400, json!({})),
            }
        }
        _ => (404, json!({})),
    }
}
