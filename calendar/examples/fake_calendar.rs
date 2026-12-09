//! A fake icloud.com calendar web service, for running the Calendar window (and `icloud calendar`) without an Apple
//! account: what bin/qa and the preview pictures run on.
//!
//!     cargo run -p icloud-calendar --example fake_calendar   # 127.0.0.1:8766
//!     ICLOUD_SESSION_MOCK=1 ICLOUD_SESSION_MOCK_URL=http://127.0.0.1:8766 \
//!       cargo run -p icloud-calendar --bin icloud-calendar-app
//!
//! Made-up calendars, events and people only, seeded around the day it starts in this computer's zone (`TZ`): four
//! calendars (Home, Work and Family to add to, Birthdays read-only), events today and across the month, an all-day
//! trip, and a weekday standup that repeats (listed as its occurrences, as icloud.com lists them). It answers what
//! `calendar/src/icloud.rs` asks, in the shapes that file's header gives: `allcollections`, `events` (those that
//! overlap `startDate`..`endDate`), `eventdetail` (with an alarm, invitees and a rule), and the adds, changes and
//! deletes (with the etag checked). Every request is recorded: `GET /fake/requests` lists them. `/fake/sign-out` signs
//! the account out (every request answers 421), until the window's Sign In (`/mock/reauthenticate`).

use std::collections::BTreeMap;
use std::sync::Mutex;

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, Weekday};
use serde_json::{Value, json};

/// The calendars, as `allcollections` hands them out.
fn collections() -> Value {
    json!([
        {"guid": "home", "title": "Home", "color": "#FF2968", "readOnly": false, "ctag": "FT=-@RU=home@S=7"},
        {"guid": "work", "title": "Work", "color": "#1BADF8", "readOnly": false, "ctag": "FT=-@RU=work@S=3"},
        {"guid": "family", "title": "Family", "color": "#63DA38", "readOnly": false, "ctag": "FT=-@RU=family@S=2"},
        {"guid": "birthdays", "title": "Birthdays", "color": "#8E8E93", "readOnly": true, "ctag": "FT=-@RU=b@S=1"},
    ])
}

fn apple(t: NaiveDateTime) -> Value {
    json!([
        t.format("%Y%m%d").to_string().parse::<u32>().unwrap_or(0),
        t.year(),
        t.month(),
        t.day(),
        chrono::Timelike::hour(&t),
        chrono::Timelike::minute(&t),
        chrono::Timelike::hour(&t) * 60 + chrono::Timelike::minute(&t)
    ])
}

fn read_apple(v: &Value) -> Option<NaiveDate> {
    let a = v.as_array()?;
    NaiveDate::from_ymd_opt(
        a.get(1)?.as_i64()? as i32,
        a.get(2)?.as_i64()? as u32,
        a.get(3)?.as_i64()? as u32,
    )
}

fn at(day: NaiveDate, h: u32, m: u32) -> NaiveDateTime {
    day.and_time(NaiveTime::from_hms_opt(h, m, 0).unwrap())
}

/// A timed event, its wall-clock times in this computer's zone (`tz` null: floating, read in the reader's zone).
fn timed(cal: &str, guid: &str, title: &str, start: NaiveDateTime, minutes: i64, extra: Value) -> Value {
    let mut e = json!({
        "guid": guid, "pGuid": cal, "title": title, "startDate": apple(start),
        "endDate": apple(start + Duration::minutes(minutes)), "etag": format!("C={guid}@U=1"), "allDay": false,
        "tz": null, "duration": minutes,
    });
    e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    e
}

/// An all-day event over `days` days from `first`: its end is the day after the last.
fn all_day(cal: &str, guid: &str, title: &str, first: NaiveDate, days: u64, extra: Value) -> Value {
    let end = first + chrono::Days::new(days);
    let mut e = json!({
        "guid": guid, "pGuid": cal, "title": title, "startDate": apple(at(first, 0, 0)), "endDate": apple(at(end, 0, 0)),
        "etag": format!("C={guid}@U=1"), "allDay": true, "tz": null, "duration": days * 1440,
    });
    e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    e
}

/// The seeded events by guid, around `today`.
fn seed(today: NaiveDate) -> BTreeMap<String, Value> {
    let day = |n: i64| today + Duration::days(n);
    let fixed = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
    // The first of `days` days from n days from today, moved past the fixed day when they would cover it: an event
    // that moves with today never lands among the fixed day's own, whose number dev/qa/week-start.jsonl counts.
    let off = |n: i64, days: i64| {
        let d = day(n);
        if d <= fixed && fixed < d + Duration::days(days) {
            fixed + Duration::days(1)
        } else {
            d
        }
    };
    let mut events = vec![
        timed(
            "home",
            "dentist",
            "Dentist",
            at(today, 10, 0),
            60,
            json!({"location": "12 Harbour St", "description": "Bring the insurance card."}),
        ),
        timed(
            "family",
            "lunch",
            "Lunch with Mira",
            at(today, 12, 30),
            75,
            json!({"location": "Corner café"}),
        ),
        timed(
            "work",
            "review",
            "Design review",
            at(today, 15, 0),
            90,
            json!({"location": "Room 4", "description": "Agenda in the shared folder.", "url": "https://example.com/agenda"}),
        ),
        timed("home", "yoga", "Yoga", at(off(1, 1), 7, 30), 60, json!({})),
        timed(
            "work",
            "planning",
            "Quarterly planning",
            at(off(2, 1), 13, 0),
            120,
            json!({"location": "Room 2"}),
        ),
        timed(
            "family",
            "dinner",
            "Dinner at Sam's",
            at(off(3, 1), 19, 0),
            150,
            json!({}),
        ),
        timed("home", "haircut", "Haircut", at(off(-2, 1), 17, 0), 45, json!({})),
        timed(
            "work",
            "launch",
            "Launch party",
            at(off(9, 1), 18, 0),
            180,
            json!({"location": "Rooftop"}),
        ),
        timed("home", "plumber", "Plumber", at(off(12, 1), 8, 0), 60, json!({})),
        timed("work", "offsite", "Team offsite", at(off(-8, 1), 9, 0), 480, json!({})),
        all_day(
            "family",
            "trip",
            "Trip to the coast",
            off(4, 3),
            3,
            json!({"location": "Seaside"}),
        ),
        all_day(
            "birthdays",
            "ada",
            "Ada's birthday",
            off(6, 1),
            1,
            json!({"readOnly": true}),
        ),
        all_day("home", "holiday", "Bank holiday", off(-5, 1), 1, json!({})),
        // On a day that does not move with today, a Monday: dev/qa/week-start.jsonl opens it and reads its week, and
        // its five events (the standup's among them) are more than a month's day shows.
        timed("family", "fair", "Winter fair", at(fixed, 11, 0), 120, json!({})),
        timed("home", "school", "School concert", at(fixed, 14, 0), 60, json!({})),
        timed("work", "retro", "Retrospective", at(fixed, 16, 30), 45, json!({})),
        timed("family", "carols", "Carol singing", at(fixed, 19, 0), 90, json!({})),
    ];
    // The weekday standup, a repeating event: listed as its occurrences, each with a guid of its own.
    // The fixed day's too, whatever today is: it is one of that day's five.
    let mut days: Vec<NaiveDate> = (-21..=42).map(day).collect();
    if !days.contains(&fixed) {
        days.push(fixed);
    }
    for d in days {
        if matches!(d.weekday(), Weekday::Sat | Weekday::Sun) {
            continue;
        }
        let guid = format!("standup__{}", d.format("%Y%m%d"));
        events.push(timed(
            "work",
            &guid,
            "Standup",
            at(d, 9, 0),
            15,
            json!({"recurrence": "standup*MME-RID"}),
        ));
    }
    events
        .into_iter()
        .map(|e| (e["guid"].as_str().unwrap().to_string(), e))
        .collect()
}

struct Fake {
    events: Mutex<BTreeMap<String, Value>>,
    signed_out: Mutex<bool>,
    requests: Mutex<Vec<Value>>,
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                out.push(u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("3F"), 16).unwrap_or(b'?'));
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
    String::from_utf8_lossy(&out).into_owned()
}

impl Fake {
    fn handle(&self, method: &str, target: &str, body: &Value) -> (u16, Value) {
        let (path, q) = target.split_once('?').unwrap_or((target, ""));
        let query: BTreeMap<String, String> = q
            .split('&')
            .filter_map(|kv| kv.split_once('='))
            .map(|(k, v)| (k.to_string(), decode(v)))
            .collect();
        self.requests
            .lock()
            .unwrap()
            .push(json!({"method": method, "path": path}));
        match path {
            "/mock/reauthenticate" => {
                *self.signed_out.lock().unwrap() = false;
                return (200, json!({"ok": true}));
            }
            "/fake/sign-out" => {
                *self.signed_out.lock().unwrap() = true;
                return (200, json!({"ok": true}));
            }
            "/fake/requests" => return (200, Value::Array(self.requests.lock().unwrap().clone())),
            _ => {}
        }
        if *self.signed_out.lock().unwrap() {
            return (421, Value::Null);
        }
        let parts: Vec<String> = path.trim_start_matches("/ca/").split('/').map(decode).collect();
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        let mut events = self.events.lock().unwrap();
        match (method, parts.as_slice()) {
            ("GET", ["allcollections"]) => (200, json!({"Collection": collections()})),
            ("GET", ["events"]) => {
                let day = |k: &str| query.get(k).and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
                let (from, to) = (day("startDate"), day("endDate"));
                let list: Vec<Value> = events
                    .values()
                    .filter(|e| {
                        let (Some(s), Some(x)) = (read_apple(&e["startDate"]), read_apple(&e["endDate"])) else {
                            return false;
                        };
                        from.is_none_or(|f| x >= f) && to.is_none_or(|t| s <= t)
                    })
                    .cloned()
                    .collect();
                (200, json!({"Event": list}))
            }
            ("GET", ["eventdetail", _, guid]) => match events.get(*guid) {
                Some(e) => {
                    let series = e["recurrence"].is_string();
                    let mut answer = json!({
                        "Event": [e],
                        "Alarm": [{"guid": format!("{guid}:a1"), "pGuid": guid, "messageType": "message",
                            "measurement": {"before": true, "weeks": 0, "days": 0, "hours": 0, "minutes": 15, "seconds": 0}}],
                        "Invitee": [],
                        "Recurrence": [],
                    });
                    if *guid == "review" {
                        answer["Invitee"] = json!([
                            {"guid": "review:mira", "pGuid": guid, "commonName": "Mira Okafor", "email": "mira@example.com",
                             "inviteeStatus": "ACCEPTED", "isOrganizer": true},
                            {"guid": "review:sam", "pGuid": guid, "commonName": "Sam Lee", "email": "sam@example.com",
                             "inviteeStatus": "NEEDS-ACTION", "isOrganizer": false},
                        ]);
                    }
                    if series {
                        answer["Recurrence"] = json!([{"guid": "standup*MME-RID", "pGuid": "standup", "freq": "daily",
                            "localizedRecurrenceRuleDisplayString": "Repeats every weekday"}]);
                    }
                    (200, answer)
                }
                None => (404, json!({})),
            },
            ("POST", ["events", _, guid]) => {
                let current = events.get(*guid).cloned();
                match query.get("methodOverride").map(String::as_str) {
                    None => {
                        if current.is_some() {
                            return (409, json!({}));
                        }
                        let mut e = body["Event"].clone();
                        e["etag"] = json!(format!("C={guid}@U=1"));
                        events.insert(guid.to_string(), e);
                        (200, json!({"Event": [], "ChangeSet": {}}))
                    }
                    Some(m @ ("PUT" | "DELETE")) => {
                        let Some(cur) = current else { return (404, json!({})) };
                        if query.get("ifMatch").map(String::as_str) != cur["etag"].as_str() {
                            return (412, json!({}));
                        }
                        if m == "DELETE" {
                            events.remove(*guid);
                        } else {
                            let mut e = body["Event"].clone();
                            let n = cur["etag"]
                                .as_str()
                                .and_then(|t| t.rsplit_once("@U="))
                                .and_then(|(_, n)| n.parse::<u32>().ok())
                                .unwrap_or(1);
                            e["etag"] = json!(format!("C={guid}@U={}", n + 1));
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
}

fn main() -> std::io::Result<()> {
    let addr = std::env::args().nth(1).unwrap_or_else(|| "127.0.0.1:8766".into());
    let server = tiny_http::Server::http(&addr).map_err(std::io::Error::other)?;
    let url = format!(
        "http://{}",
        server
            .server_addr()
            .to_ip()
            .ok_or_else(|| std::io::Error::other("no address"))?
    );
    let fake = Fake {
        events: Mutex::new(seed(Local::now().date_naive())),
        signed_out: Mutex::new(false),
        requests: Mutex::default(),
    };
    // Flushed: bin/qa reads the address from a file, where stdout is not line-buffered.
    println!("Fake iCloud Calendar on {url}");
    std::io::Write::flush(&mut std::io::stdout())?;
    for mut request in server.incoming_requests() {
        let mut body = Vec::new();
        let _ = std::io::Read::read_to_end(request.as_reader(), &mut body);
        let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let (status, reply) = fake.handle(request.method().as_str(), request.url(), &body);
        let header = tiny_http::Header::from_bytes("Content-Type", "application/json").expect("a header");
        let _ = request.respond(
            tiny_http::Response::from_string(reply.to_string())
                .with_status_code(status)
                .with_header(header),
        );
    }
    Ok(())
}
