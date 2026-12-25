//! The built `icloud calendar` against a fake icloud.com calendar service (`calendar/tests/fake/`), through icloud-session's mock
//! mode: no session bus, no network beyond loopback, a home of its own, and a stand-in `xdg-open` that only writes
//! down what it was asked to open (`calendar/tests/bin/xdg-open`). Clock times are UTC (`TZ`), whatever this machine's zone.
//! (From Cloud Calendar v0.5.0 `crates/cloud-calendar/tests/cli.rs`, its iCloud half.)

#[path = "../../calendar/tests/fake/mod.rs"]
mod fake;

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::Ordering;

use icloud_app::testing::{code, failure, stderr, stdout};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, ToSpan, civil};
use serde_json::{Value, json};

/// `hour` o'clock on `day`, in UTC.
fn utc_at(day: civil::Date, hour: i8) -> Timestamp {
    day.at(hour, 0, 0, 0)
        .to_zoned_datetime(TimeZone::UTC)
        .unwrap()
        .timestamp()
}

/// The date in UTC (the zone the commands run in here) `days` from now.
fn utc_day(days: i64) -> civil::Date {
    (Timestamp::now() + SignedDuration::from_hours(24 * days))
        .to_zoned_datetime(TimeZone::UTC)
        .date()
}

struct Env {
    tmp: icloud_session::temp::TempDir,
    fake: fake::Fake,
}

fn start() -> Env {
    Env {
        tmp: icloud_session::temp::tempdir().unwrap(),
        fake: fake::start(),
    }
}

impl Env {
    fn path(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        self.command_of(&[&["calendar"], args].concat())
    }

    /// `icloud` itself with these arguments (`icloud open calendar:<id>`).
    fn command_of(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_icloud"));
        c.args(args)
            .env_clear()
            .env("ICLOUD_SESSION_MOCK", "1")
            .env("ICLOUD_SESSION_MOCK_URL", &self.fake.url)
            .env("HOME", self.path("home"))
            .env("XDG_DATA_HOME", self.path("data"))
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("XDG_STATE_HOME", self.path("state"))
            .env("XDG_RUNTIME_DIR", self.path("run"))
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus")
            // Only the stand-in xdg-open: the real one is never on the path.
            .env(
                "PATH",
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../calendar/tests/bin"),
            )
            .env("FAKE_OPEN_LOG", self.path("opened.log"))
            .env("FAKE_NOTIFY_LOG", self.path("notified.log"))
            // No window, unless a test names the stand-in: `open` then opens icloud.com's page.
            .env("ICLOUD_CALENDAR_APP", self.path("no-window"))
            .env("LC_ALL", "C")
            .env("TZ", "UTC")
            .stdin(Stdio::null());
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// The envelope of a command that worked, run with `--json`.
    fn json(&self, args: &[&str]) -> Value {
        self.json_with(args, &[])
    }

    fn json_with(&self, args: &[&str], vars: &[(&str, &Path)]) -> Value {
        let mut all = vec!["--json"];
        all.extend(args);
        let out = self.command(&all).envs(vars.iter().copied()).output().unwrap();
        assert_eq!(code(&out), 0, "{args:?}: {}", stderr(&out));
        let v: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{args:?}: not JSON ({e}): {}", stdout(&out)));
        assert_eq!(v["ok"], true, "{v}");
        v
    }

    /// The error of a command that failed, run with `--json`: exit 1, nothing on stdout, one object on stderr.
    fn fails(&self, args: &[&str]) -> Value {
        let mut all = vec!["--json"];
        all.extend(args);
        failure(&self.run(&all))["error"].clone()
    }

    fn opened(&self) -> Vec<String> {
        std::fs::read_to_string(self.path("opened.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn requests(&self, method: &str) -> Vec<fake::Req> {
        self.fake
            .log
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.method == method)
            .cloned()
            .collect()
    }

    fn last_post(&self) -> fake::Req {
        self.requests("POST").pop().unwrap()
    }

    /// Puts an event in the "home" calendar, from `start` (UTC, to the minute) for an hour.
    fn add(&self, guid: &str, title: &str, start: Timestamp, extra: Value) {
        let date = |t: Timestamp| {
            let t = t.to_zoned_datetime(TimeZone::UTC);
            json!([
                t.strftime("%Y%m%d").to_string().parse::<u32>().unwrap(),
                t.year(),
                t.month(),
                t.day(),
                t.hour(),
                t.minute(),
                i32::from(t.hour()) * 60 + i32::from(t.minute())
            ])
        };
        let mut e = fake::event(
            guid,
            title,
            date(start),
            date(start + SignedDuration::from_hours(1)),
            extra,
        );
        e["tz"] = json!("UTC");
        self.fake.events.lock().unwrap().insert(guid.into(), e);
    }
}

fn ids(v: &Value) -> Vec<String> {
    v["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_string())
        .collect()
}

const OCTOBER: [&str; 4] = ["--since", "2026-10-01", "--before", "2026-11-01"];

fn search(env: &Env, args: &[&str]) -> Value {
    let mut all = vec!["search"];
    all.extend(args);
    all.extend(OCTOBER);
    env.json(&all)
}

#[test]
fn calendars_and_the_events_of_a_range_are_read_from_the_web_calendar() {
    let env = start();
    let v = env.json(&["calendar", "list"]);
    assert_eq!(
        v["data"],
        json!([
            {"id": "birthdays", "name": "Birthdays", "color": "#8E8E93", "writable": false},
            {"id": "home", "name": "Home", "color": "#FF2968", "writable": true},
        ])
    );
    assert_eq!(v["summary"], "2 calendars");

    let v = env.json(&["list", "--from", "2026-10-12", "--days", "7"]);
    assert_eq!(ids(&v), ["home/standup~20261013T080000Z", "home/dentist", "home/trip"]);
    assert_eq!(v["summary"], "3 events in 7 days from 2026-10-12");
    // 10:00 in London (BST) is 09:00 UTC.
    assert_eq!(
        v["data"][1],
        json!({
            "id": "home/dentist", "calendar_id": "home", "calendar": "Home", "color": "#FF2968", "title": "Dentist",
            "start": "2026-10-14T09:00:00+00:00", "end": "2026-10-14T10:00:00+00:00", "all_day": false,
            "location": "Main St", "notes": "bring forms", "recurring": false,
        })
    );
    assert_eq!(
        (&v["data"][2]["start"], &v["data"][2]["end"], &v["data"][2]["all_day"]),
        (&json!("2026-10-16"), &json!("2026-10-18"), &json!(true))
    );
    assert_eq!(v["data"][0]["recurring"], true);
    let get = env
        .requests("GET")
        .into_iter()
        .find(|r| r.path == "/ca/events")
        .unwrap();
    assert_eq!(
        (
            get.query["startDate"].as_str(),
            get.query["endDate"].as_str(),
            get.query["usertz"].as_str(),
            get.query["lang"].as_str()
        ),
        ("2026-10-12", "2026-10-18", "UTC", "en-us"),
        "an inclusive window in your zone"
    );

    // The week a day falls in, Monday to Sunday.
    let v = env.json(&["list", "--range", "week", "--from", "2026-10-14"]);
    assert_eq!(ids(&v), ["home/standup~20261013T080000Z", "home/dentist", "home/trip"]);
    assert_eq!(v["summary"], "3 events in the week of 2026-10-12");
    assert_eq!(
        ids(&env.json(&["list", "--range", "week", "--from", "2026-10-19"])).len(),
        0
    );

    // Multi-year spans up to ten years (3660 days) work; 0 and > 3660 are usage errors.
    assert_eq!(
        ids(&env.json(&["list", "--from", "2026-10-12", "--days", "731"])),
        ["home/standup~20261013T080000Z", "home/dentist", "home/trip"]
    );
    assert_eq!(
        ids(&env.json(&["list", "--from", "2026-10-12", "--days", "3660"])),
        ["home/standup~20261013T080000Z", "home/dentist", "home/trip"]
    );
    for bad in ["0", "3661"] {
        assert_eq!(env.fails(&["list", "--days", bad])["code"], "usage", "--days {bad}");
    }

    // Today, and this week: an event at noon today (UTC, as the command is run).
    let noon = utc_at(utc_day(0), 12);
    env.add("now", "Now", noon, json!({}));
    assert_eq!(ids(&env.json(&["list", "--range", "today"])), ["home/now"]);
    assert_eq!(ids(&env.json(&["list", "--range", "week"])), ["home/now"]);
    assert_eq!(ids(&env.json(&["list"])), ["home/now"]);
    assert_eq!(ids(&env.json(&["list", "--from", "-1", "--days", "1"])).len(), 0);
}

/// A time is shown in your zone, with its offset as `+05:30`, and iCloud is asked in that zone by its IANA name, whether
/// `TZ` names it or the path of its file.
#[test]
fn times_are_shown_in_your_zone_and_asked_for_by_its_name() {
    let env = start();
    for (tz, name, start, end) in [
        (
            "Asia/Kolkata",
            "Asia/Kolkata",
            "2026-10-14T14:30:00+05:30",
            "2026-10-14T15:30:00+05:30",
        ),
        (
            "/usr/share/zoneinfo/America/New_York",
            "America/New_York",
            "2026-10-14T05:00:00-04:00",
            "2026-10-14T06:00:00-04:00",
        ),
    ] {
        let v = env.json_with(
            &["list", "--from", "2026-10-12", "--days", "7"],
            &[("TZ", Path::new(tz))],
        );
        assert_eq!(
            ids(&v),
            ["home/standup~20261013T080000Z", "home/dentist", "home/trip"],
            "{tz}"
        );
        assert_eq!(
            (&v["data"][1]["start"], &v["data"][1]["end"]),
            (&json!(start), &json!(end)),
            "{tz}"
        );
        assert_eq!(
            (&v["data"][2]["start"], &v["data"][2]["end"]),
            (&json!("2026-10-16"), &json!("2026-10-18"))
        );
        let get = env
            .requests("GET")
            .into_iter()
            .rfind(|r| r.path == "/ca/events")
            .unwrap();
        assert_eq!(get.query["usertz"].as_str(), name, "{tz}");
    }
}

#[test]
fn each_mode_prints_its_own_and_text_is_for_a_terminal() {
    let env = start();
    let agenda = ["list", "--from", "2026-10-12", "--days", "7"];
    let out = |mode: &str, args: &[&str]| {
        let mut all = vec![mode];
        all.extend(args);
        let out = env.run(&all);
        assert_eq!(code(&out), 0, "{}", stderr(&out));
        stdout(&out)
    };
    assert_eq!(out("--ids-only", &["calendar", "list"]), "birthdays\nhome\n");
    assert_eq!(out("--count", &["calendar", "list"]), "2\n");
    assert_eq!(
        out("--ids-only", &agenda),
        "home/standup~20261013T080000Z\nhome/dentist\nhome/trip\n"
    );
    assert_eq!(out("--count", &agenda), "3\n");
    let quiet: Value = serde_json::from_str(&out("--quiet", &agenda)).unwrap();
    assert_eq!(quiet.as_array().map(Vec::len), Some(3), "the data alone: {quiet}");
    assert_eq!(out("--ids-only", &["show", "home/dentist"]), "home/dentist\n");
    assert_eq!(out("--count", &["show", "home/dentist"]), "1\n");

    let text = out("--styled", &["calendar", "list"]);
    assert_eq!(text, "Birthdays (read-only)  birthdays\nHome  home\n");
    let text = out("--styled", &agenda);
    assert!(
        text.starts_with("Tue 13 Oct\n  08:00–08:15 Standup ↻  · Home\n    home/standup~20261013T080000Z\n"),
        "{text}"
    );
    assert!(
        text.contains("  09:00–10:00 Dentist  · Home · Main St\n    home/dentist\n"),
        "{text}"
    );
    // An all-day event of two days shows on each.
    assert_eq!(text.matches("  all day     Trip  · Home\n").count(), 2, "{text}");
    let text = out(
        "--styled",
        &["search", "dentist", "--since", "2026-10-01", "--before", "2026-11-01"],
    );
    assert_eq!(
        text,
        "Wed 14 Oct 2026 09:00–10:00  Dentist  · Home · Main St\n    home/dentist\n1 events with \"dentist\" from 2026-10-01 to 2026-11-01\n"
    );
    let text = out("--styled", &["show", "home/dentist"]);
    for line in [
        "Dentist\n",
        "  Calendar:  Home\n",
        "  When:      Wed 14 Oct 2026 09:00–10:00\n",
        "  Location:  Main St\n",
        "  Attendees: Mira Okafor <mira@example.com>: accepted, organizer\n",
        "             sam@example.com: pending\n",
        "  Alarms:    30 minutes before (message)\n",
        "  Notes:\n    bring forms\n",
        "  ID:        home/dentist\n",
    ] {
        assert!(text.contains(line), "{line:?} in {text}");
    }
    assert_eq!(out("--styled", &["list", "--from", "2026-11-01"]), "No events.\n");
}

#[test]
fn signed_out_every_command_that_asks_icloud_says_to_sign_in() {
    let env = start();
    env.fake.signed_out.store(true, Ordering::SeqCst);
    for args in [
        &["calendar", "list"][..],
        &["list"],
        &["list", "--range", "today"],
        &["list", "--range", "week"],
        &["search", "dentist"],
        &["search", "--calendar", "Home"],
        &["show", "home/dentist"],
        &[
            "add",
            "--calendar",
            "home",
            "--title",
            "Lunch",
            "--start",
            "2026-10-15 12:30",
        ],
        &["edit", "home/dentist", "--title", "x"],
        &["delete", "home/dentist", "--yes"],
        &["watch", "--max-polls", "1"],
    ] {
        let error = env.fails(args);
        assert_eq!(error["code"], "sign_in_required", "{args:?}: {error}");
        assert!(
            error["hint"].as_str().unwrap().contains("icloud auth sign-in"),
            "{args:?}: {error}"
        );
    }
    assert!(env.requests("POST").is_empty(), "nothing was written");
    let out = env.run(&["--styled", "list", "--range", "today"]);
    assert_eq!((code(&out), stdout(&out).as_str()), (1, ""));
    let said = stderr(&out);
    assert!(
        said.starts_with("error: sign in to iCloud required") && said.contains("hint: run `icloud auth sign-in`"),
        "{said}"
    );
    // Signed in again, the same command answers.
    env.fake.signed_out.store(false, Ordering::SeqCst);
    assert_eq!(
        env.json(&["calendar", "list"])["data"].as_array().map(Vec::len),
        Some(2)
    );
}

#[test]
fn an_event_is_added_changed_and_deleted() {
    let env = start();
    let v = env.json(&[
        "add",
        "--calendar",
        "home",
        "--title",
        "Lunch",
        "--start",
        "2026-10-15 12:30",
        "--length",
        "45m",
        "--location",
        "Café",
    ]);
    let id = v["data"]["id"].as_str().unwrap().to_string();
    let guid = id.strip_prefix("home/").unwrap().to_string();
    assert_eq!(
        v["summary"],
        "added \"Lunch\" (2026-10-15T12:30:00+00:00 – 2026-10-15T13:15:00+00:00)"
    );
    let post = env.last_post();
    assert_eq!(post.path, format!("/ca/events/home/{guid}"));
    assert_eq!(
        post.body["ClientState"]["Collection"],
        json!([{"guid": "home", "ctag": "FT=-@RU=home@S=7"}]),
        "the calendar's fresh ctag"
    );
    let ev = &post.body["Event"];
    assert_eq!(
        (ev["startDate"].clone(), ev["endDate"].clone()),
        (
            json!([20261015, 2026, 10, 15, 12, 30, 750]),
            json!([20261015, 2026, 10, 15, 13, 15, 795])
        )
    );
    assert_eq!(
        (
            ev["duration"].clone(),
            ev["tz"].clone(),
            ev["etag"].clone(),
            ev["location"].clone(),
            ev["pGuid"].clone()
        ),
        (json!(45), json!("UTC"), json!(""), json!("Café"), json!("home"))
    );
    assert_eq!(
        (post.query["startDate"].as_str(), post.query["endDate"].as_str()),
        ("2026-10-15", "2026-10-15")
    );
    assert!(!post.query.contains_key("methodOverride"));

    // A date alone is an all-day event of one day; an end makes it longer.
    let v = env.json(&["add", "--calendar", "home", "--title", "Fair", "--start", "2026-10-20"]);
    let fair = v["data"]["id"].as_str().unwrap().to_string();
    let ev = env.last_post().body["Event"].clone();
    assert_eq!(
        (
            ev["allDay"].clone(),
            ev["tz"].clone(),
            ev["duration"].clone(),
            ev["endDate"].clone()
        ),
        (
            json!(true),
            Value::Null,
            json!(1440),
            json!([20261021, 2026, 10, 21, 0, 0, 0])
        )
    );
    let shown = env.json(&["show", &fair]);
    assert_eq!(
        (
            &shown["data"]["start"],
            &shown["data"]["end"],
            &shown["data"]["all_day"]
        ),
        (&json!("2026-10-20"), &json!("2026-10-21"), &json!(true))
    );

    // What cannot be added, and why.
    let add = |calendar: &'static str, title: &'static str, start: &'static str, more: &[&'static str]| {
        let mut args = vec!["add", "--calendar", calendar, "--title", title, "--start", start];
        args.extend(more);
        env.fails(&args)
    };
    let posts = env.requests("POST").len();
    assert_eq!(add("birthdays", "x", "2026-10-15", &[])["code"], "read_only");
    assert_eq!(add("nope", "x", "2026-10-15", &[])["code"], "not_found");
    assert_eq!(add("home/dentist", "x", "2026-10-15", &[])["code"], "usage");
    assert_eq!(add("home", " ", "2026-10-15", &[])["code"], "usage");
    assert_eq!(add("home", "x", "someday", &[])["code"], "usage");
    assert_eq!(
        add("home", "x", "2026-10-15 12:00", &["--end", "2026-10-15 11:00"])["code"],
        "usage"
    );
    assert_eq!(
        add("home", "x", "2026-10-15 12:00", &["--end", "2026-10-16"])["code"],
        "usage"
    );
    assert_eq!(
        add("home", "x", "2026-10-15 12:00", &["--length", "soon"])["code"],
        "usage"
    );
    assert_eq!(
        add("home", "x", "2026-10-15", &["--end", "2026-10-16", "--length", "1d"])["code"],
        "usage",
        "an end or a length, not both"
    );
    assert_eq!(env.requests("POST").len(), posts, "none of them was sent");

    // A move keeps the length and sends the whole event back with its etag and its own alarms.
    let v = env.json(&[
        "edit",
        "home/dentist",
        "--start",
        "2026-10-14 15:00",
        "--title",
        "Dentist (moved)",
    ]);
    assert_eq!(
        (&v["data"], &v["summary"]),
        (&json!({"id": "home/dentist"}), &json!("changed home/dentist"))
    );
    let put = env.last_post();
    assert_eq!(put.path, "/ca/events/home/dentist");
    assert_eq!(
        (put.query["methodOverride"].as_str(), put.query["ifMatch"].as_str()),
        ("PUT", "C=dentist@U=1")
    );
    assert_eq!(put.body["Alarm"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        (&put.body["Alarm"][0]["guid"], &put.body["Alarm"][0]["pGuid"]),
        (&json!("dentist:a1"), &json!("dentist"))
    );
    assert_eq!(put.body["Invitee"].as_array().map(Vec::len), Some(2));
    let stored = env.fake.events.lock().unwrap()["dentist"].clone();
    assert_eq!(
        (
            stored["title"].clone(),
            stored["location"].clone(),
            stored["description"].clone()
        ),
        (json!("Dentist (moved)"), json!("Main St"), json!("bring forms"))
    );
    assert_eq!(
        (
            stored["startDate"].clone(),
            stored["endDate"].clone(),
            stored["tz"].clone()
        ),
        (
            json!([20261014, 2026, 10, 14, 15, 0, 900]),
            json!([20261014, 2026, 10, 14, 16, 0, 960]),
            json!("UTC")
        )
    );
    // An empty location clears it, and the times stay as they were.
    env.json(&["edit", "home/dentist", "--location", "", "--notes", "new notes"]);
    let stored = env.fake.events.lock().unwrap()["dentist"].clone();
    assert_eq!(
        (
            stored["location"].clone(),
            stored["description"].clone(),
            stored["startDate"].clone()
        ),
        (
            json!(""),
            json!("new notes"),
            json!([20261014, 2026, 10, 14, 15, 0, 900])
        )
    );

    // What cannot be changed.
    let posts = env.requests("POST").len();
    assert_eq!(env.fails(&["edit", "home/dentist"])["code"], "usage");
    assert_eq!(env.fails(&["edit", "home/dentist", "--title", " "])["code"], "usage");
    assert_eq!(
        env.fails(&["edit", "home/dentist", "--end", "2026-10-14 01:00"])["code"],
        "usage"
    );
    assert_eq!(env.fails(&["edit", "dentist", "--title", "x"])["code"], "usage");
    assert_eq!(env.fails(&["edit", "home/nope", "--title", "x"])["code"], "not_found");
    // Repeating events are read-only: an occurrence by its ID, and the series by its own guid.
    for id in ["home/standup~20261013T080000Z", "home/standup"] {
        let error = env.fails(&["edit", id, "--title", "x"]);
        assert_eq!(error["code"], "read_only", "{id}: {error}");
        assert!(error["message"].as_str().unwrap().contains("repeating"), "{error}");
        let error = env.fails(&["delete", id, "--yes"]);
        assert_eq!(error["code"], "read_only", "{id}: {error}");
    }
    assert_eq!(env.requests("POST").len(), posts, "none of them was sent");
    assert_eq!(env.fake.events.lock().unwrap()["standup"]["title"], "Standup");

    // A delete asks first, and here nobody can be asked.
    let error = env.fails(&["delete", &id]);
    assert_eq!(error["code"], "usage", "{error}");
    assert!(error["hint"].as_str().unwrap().contains("--yes"), "{error}");
    assert!(env.fake.events.lock().unwrap().contains_key(&guid));
    let v = env.json(&["delete", &id, "--yes"]);
    assert_eq!(
        (&v["data"], v["summary"].as_str()),
        (&json!({"id": id}), Some(format!("deleted {id}").as_str()))
    );
    let del = env.last_post();
    assert_eq!(
        (
            del.query["methodOverride"].clone(),
            del.query["ifMatch"].clone(),
            del.body["Event"].clone()
        ),
        ("DELETE".to_string(), format!("C={guid}@U=1"), json!({}))
    );
    assert!(!env.fake.events.lock().unwrap().contains_key(&guid));
    assert_eq!(env.fails(&["delete", &id, "--yes"])["code"], "not_found");
    assert_eq!(env.fails(&["delete", "dentist", "--yes"])["code"], "usage");
}

#[test]
fn an_event_that_changed_elsewhere_is_a_conflict_and_iclouds_trouble_is_said_as_such() {
    let env = start();
    env.fake.stale.store(true, Ordering::SeqCst);
    let error = env.fails(&["edit", "home/dentist", "--title", "x"]);
    assert_eq!(error["code"], "conflict", "{error}");
    let error = env.fails(&["delete", "home/dentist", "--yes"]);
    assert_eq!(error["code"], "conflict", "{error}");
    assert_eq!(env.fake.events.lock().unwrap()["dentist"]["title"], "Dentist");
    env.fake.stale.store(false, Ordering::SeqCst);

    // An event whose dates cannot be read, and one with no etag to write it by.
    let broken = fake::event("broken", "Broken", json!("soon"), json!(null), json!({}));
    env.fake.events.lock().unwrap().insert("broken".into(), broken);
    let error = env.fails(&["list", "--from", "2026-10-12"]);
    assert_eq!(error["code"], "bad_response", "{error}");
    assert!(error["hint"].as_str().unwrap().contains("try again later"), "{error}");
    env.fake.events.lock().unwrap().remove("broken");
    env.fake.events.lock().unwrap().get_mut("dentist").unwrap()["etag"] = json!("");
    assert_eq!(
        env.fails(&["edit", "home/dentist", "--title", "x"])["code"],
        "bad_response"
    );

    // Nothing answers at the address at all.
    let out = env
        .command(&["--json", "calendar", "list"])
        .env("ICLOUD_SESSION_MOCK_URL", "http://127.0.0.1:1")
        .output()
        .unwrap();
    assert_eq!(failure(&out)["error"]["code"], "offline");
}

#[test]
fn search_finds_events_by_their_words() {
    let env = start();
    // Every word, in the title, the location or the notes, whatever its case.
    let v = search(&env, &["dentist"]);
    assert_eq!(ids(&v), ["home/dentist"], "{v}");
    assert_eq!(v["summary"], "1 events with \"dentist\" from 2026-10-01 to 2026-11-01");
    let v = search(&env, &["DENT", "main", "Forms"]);
    assert_eq!(ids(&v), ["home/dentist"], "title, location and notes: {v}");
    let v = search(&env, &["dentist lisbon"]);
    assert_eq!(ids(&v).len(), 0, "a word that is nowhere: {v}");
    assert_eq!(
        v["summary"],
        "0 events with \"dentist lisbon\" from 2026-10-01 to 2026-11-01"
    );
    // The start of a word and its middle; a repeating event is found by its occurrence.
    for part in ["stand", "TAND", "dup"] {
        let v = search(&env, &[part]);
        assert_eq!(ids(&v), ["home/standup~20261013T080000Z"], "{part}: {v}");
    }
    // Someone invited is not in the title, the location or the notes.
    assert_eq!(ids(&search(&env, &["mira"])).len(), 0);

    // No words: everything in the window. All of it is past, so the latest comes first.
    let all = search(&env, &[]);
    assert_eq!(
        ids(&all),
        ["home/trip", "home/dentist", "home/standup~20261013T080000Z"]
    );
    assert_eq!(all["summary"], "3 events from 2026-10-01 to 2026-11-01");
    let v = search(&env, &["--limit", "2"]);
    assert_eq!(ids(&v), ["home/trip", "home/dentist"]);
    assert_eq!(v["summary"], "the first 2 of 3 events from 2026-10-01 to 2026-11-01");

    // One calendar, by its name or its ID, and a mistake in it said as one.
    for calendar in ["home", "Home", "HOME"] {
        let v = search(&env, &["--calendar", calendar]);
        assert_eq!(ids(&v).len(), 3, "{calendar}: {v}");
        assert!(
            v["summary"]
                .as_str()
                .unwrap()
                .contains(&format!(" in calendar {calendar} ")),
            "{v}"
        );
    }
    assert_eq!(ids(&search(&env, &["--calendar", "Birthdays"])).len(), 0);
    let mut nope = vec!["search", "--calendar", "Nope"];
    nope.extend(OCTOBER);
    assert_eq!(env.fails(&nope)["code"], "not_found");

    // With no window given: a year back to a year ahead, what is ahead first and the soonest first.
    let (soon, later, past) = (utc_day(3), utc_day(30), utc_day(-30));
    for (guid, day) in [("later", later), ("past", past), ("soon", soon)] {
        env.add(guid, "Checkup", utc_at(day, 9), json!({}));
    }
    let v = env.json(&["search", "checkup"]);
    assert_eq!(ids(&v), ["home/soon", "home/later", "home/past"]);
    assert!(
        v["summary"]
            .as_str()
            .unwrap()
            .ends_with("(one year back to one year ahead)"),
        "{v}"
    );
    let v = env.json(&["search", "checkup", "--since", "today"]);
    assert_eq!(ids(&v), ["home/soon", "home/later"]);
    let v = env.json(&["search", "checkup", "--since", "-40", "--before", "today"]);
    assert_eq!(ids(&v), ["home/past"]);

    // --limit above 500 is allowed (matching `calendar list` and --all).
    assert_eq!(ids(&search(&env, &["--limit", "600"])).len(), 3);
    assert_eq!(ids(&search(&env, &["--all", "--limit", "600"])).len(), 3);

    // A window that is none.
    for wrong in [
        &["search", "--limit", "0"][..],
        &["search", "--since", "2026-10-02", "--before", "2026-10-02"],
        &["search", "--since", "2000-01-01", "--before", "2026-10-02"],
        &["search", "--since", "someday"],
    ] {
        assert_eq!(env.fails(wrong)["code"], "usage", "{wrong:?}");
    }
}

#[test]
fn event_show_reads_one_event_in_full() {
    let env = start();
    let show = |id: &str| {
        let v = env.json(&["show", id]);
        assert_eq!(v["data"]["id"], id, "an event keeps the ID it was asked for by");
        v["data"].clone()
    };
    // What a listing says, and the invitees, alarms and link only the event's own read does.
    assert_eq!(
        show("home/dentist"),
        json!({
            "id": "home/dentist", "calendar_id": "home", "calendar": "Home",
            "color": "#FF2968", "title": "Dentist",
            "start": "2026-10-14T09:00:00+00:00", "end": "2026-10-14T10:00:00+00:00", "all_day": false,
            "location": "Main St", "notes": "bring forms", "recurring": false,
            "attendees": [
                {"name": "Mira Okafor", "email": "mira@example.com", "answer": "accepted", "organizer": true},
                {"email": "sam@example.com", "answer": "pending", "organizer": false},
            ],
            "alarms": [{"minutes_before": 30, "how": "message"}],
        })
    );
    // One occurrence of a repeating event: its own start, and its series' rule in Apple's words.
    let standup = show("home/standup~20261013T080000Z");
    assert_eq!(
        (
            &standup["start"],
            &standup["end"],
            &standup["recurring"],
            &standup["repeat"]
        ),
        (
            &json!("2026-10-13T08:00:00+00:00"),
            &json!("2026-10-13T08:15:00+00:00"),
            &json!(true),
            &json!("Repeats every week")
        )
    );
    // An occurrence a week on is that week's, though icloud.com answers with the series as it began.
    let later = show("home/standup~20261020T080000Z");
    assert_eq!(
        (&later["start"], &later["end"]),
        (&json!("2026-10-20T08:00:00+00:00"), &json!("2026-10-20T08:15:00+00:00"))
    );
    let trip = show("home/trip");
    assert_eq!(
        (&trip["start"], &trip["end"], &trip["all_day"]),
        (&json!("2026-10-16"), &json!("2026-10-18"), &json!(true))
    );
    // An event's guid is one segment of the path that reads it, whatever it holds; and its link is its URL field.
    let at = utc_at(utc_day(0), 8);
    env.add("a?b/c", "Odd", at, json!({"url": "https://example.com/agenda"}));
    let odd = show("home/a?b/c");
    assert_eq!(
        (&odd["title"], &odd["link"]),
        (&json!("Odd"), &json!("https://example.com/agenda"))
    );
    assert!(
        env.requests("GET")
            .iter()
            .any(|r| r.path == "/ca/eventdetail/home/a%3Fb%2Fc"),
        "{:?}",
        env.requests("GET").last()
    );

    assert_eq!(env.fails(&["show", "home/nope"])["code"], "not_found");
    for wrong in ["dentist", "home/", "home/..", ""] {
        assert_eq!(env.fails(&["show", wrong])["code"], "usage", "{wrong:?}");
    }
}

#[test]
fn watch_prints_a_line_as_an_event_reaches_its_lead() {
    let env = start();
    // The event starts in five to six minutes, so its ten-minute lead was reached four to five minutes ago: a
    // reader that starts now is told nothing, one that was away for an hour is told of it.
    let start = Timestamp::now() + SignedDuration::from_mins(6);
    env.add("soon", "Soon", start, json!({"location": "Room 2"}));
    let all_day = fake::event(
        "fair",
        "Fair",
        json!([
            0,
            start.strftime("%Y").to_string().parse::<i32>().unwrap(),
            1,
            1,
            0,
            0,
            0
        ]),
        json!([
            0,
            start.strftime("%Y").to_string().parse::<i32>().unwrap() + 1,
            12,
            31,
            0,
            0,
            0
        ]),
        json!({"allDay": true, "tz": null}),
    );
    env.fake.events.lock().unwrap().insert("fair".into(), all_day);
    let now = env.run(&["watch", "--max-polls", "1"]);
    assert!(now.status.success() && now.stdout.is_empty(), "{now:?}");
    let hour_ago = (Timestamp::now() - SignedDuration::from_hours(1))
        .as_millisecond()
        .to_string();
    let out = env.run(&["watch", "--since", &hour_ago, "--max-polls", "1"]);
    assert!(out.status.success(), "{out:?}");
    let printed = stdout(&out);
    // One JSON object a line, and nothing else: no envelope, and no all-day event.
    assert_eq!(printed.lines().count(), 1, "{printed}");
    let line: Value = serde_json::from_str(printed.trim_end()).unwrap();
    let begins = start.as_second() / 60 * 60;
    assert_eq!(
        line,
        json!({
            "source": "calendar",
            "id": format!("home/soon|{begins}|10"),
            "at": (begins - 600) * 1000,
            "from": "Home",
            "title": "Soon",
            "text": line["text"],
            "event": "home/soon",
            "start": Timestamp::from_second(begins).unwrap().strftime("%Y-%m-%dT%H:%M:%SZ").to_string(),
            "end": Timestamp::from_second(begins + 3600).unwrap().strftime("%Y-%m-%dT%H:%M:%SZ").to_string(),
            "location": "Room 2",
            "minutes_before": 10,
        })
    );
    let text = line["text"].as_str().unwrap();
    assert!(
        text.starts_with("Soon · in ") && text.ends_with(" · Room 2 · Home"),
        "{text}"
    );
    // The line's `event` is the ID the other commands take.
    assert_eq!(env.json(&["show", "home/soon"])["data"]["title"], "Soon");

    // Other leads: each is a line, in the order they were reached; one not reached yet is not said.
    let out = env.run(&[
        "watch",
        "--since",
        &hour_ago,
        "--max-polls",
        "1",
        "--minutes-before",
        "10,30",
        "--json",
    ]);
    let leads: Vec<i64> = stdout(&out)
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["minutes_before"]
                .as_i64()
                .unwrap()
        })
        .collect();
    assert_eq!(leads, [30, 10]);
    let out = env.run(&[
        "watch",
        "--since",
        &hour_ago,
        "--max-polls",
        "2",
        "--interval",
        "1",
        "--minutes-before",
        "2",
    ]);
    assert!(out.status.success() && out.stdout.is_empty(), "{out:?}");
    // Without push, each look (every --interval) reads the calendar.
    let reads = |env: &Env| env.requests("GET").iter().filter(|r| r.path == "/ca/events").count();
    let before = reads(&env);
    env.run(&["watch", "--max-polls", "2", "--interval", "1"]);
    assert_eq!(reads(&env), before + 2);
    // It only reads, and opens and saves nothing.
    assert!(env.requests("POST").is_empty());
    assert!(env.opened().is_empty());
    assert!(!env.path("home").exists() && !env.path("data").exists() && !env.path("state").exists());

    // What it is given is checked, and a failure is the usual one.
    for wrong in [
        &["watch", "--interval", "0"][..],
        &["watch", "--interval", "3601"],
        &["watch", "--minutes-before", "10081"],
        &["watch", "--since", "9223372036854775807"],
        &["watch", "--since", "yesterday"],
    ] {
        assert_eq!(env.fails(wrong)["code"], "usage", "{wrong:?}");
    }
}

#[test]
fn days_dates_and_lengths_out_of_range_are_refused() {
    let env = start();
    let add = ["add", "--calendar", "home", "--title", "X", "--start"];
    let with = |start: &'static str, length: &'static str| {
        let mut args = add.to_vec();
        args.extend([start, "--length", length]);
        args
    };
    for args in [
        vec!["list", "--days", "0"],
        vec!["list", "--days", "3661"],
        vec!["list", "--from", "+999999999999"],
        vec!["list", "--from", "+99999999999999999999"],
        vec!["list", "--from", "next week"],
        vec!["list", "--range", "week", "--from", "+999999999999"],
        with("2026-10-15 09:00", "100000000d"),
        with("2026-10-15 09:00", "1000000000000000m"),
        with("9999-12-31 23:30", "1h"),
    ] {
        let error = env.fails(&args);
        assert_eq!(error["code"], "usage", "{args:?}: {error}");
    }
    assert!(env.requests("POST").is_empty());
}

/// Every failure exits 1 with stdout empty, so a pipeline never reads an error as data: as text with `--styled`
/// (clap's usage errors included, which would otherwise exit 2), and as a JSON error on stderr in the other modes.
#[test]
fn failures_exit_1_on_stderr_in_every_mode() {
    let env = start();
    let error = env.fails(&["no-such-command"]);
    assert_eq!(error["code"], "usage", "{error}");
    assert!(error["hint"].as_str().unwrap().contains("--help"), "{error}");
    assert_eq!(env.fails(&[])["code"], "usage", "a command is needed");
    for (args, kind) in [
        (&["--styled", "no-such-command"][..], None),
        (&["--styled", "list", "--days", "0"], None),
        (&["--styled", "show", "home/nope"], None),
        (&["--quiet", "list", "--days", "0"], Some("usage")),
        (&["--count", "show", "home/nope"], Some("not_found")),
        (
            &["--ids-only", "edit", "home/standup~20261013T080000Z", "--title", "x"],
            Some("read_only"),
        ),
    ] {
        let out = env.run(args);
        let said = stderr(&out);
        assert_eq!(code(&out), 1, "{args:?}: {said}");
        assert!(out.stdout.is_empty(), "{args:?} wrote to stdout: {}", stdout(&out));
        match kind {
            None => assert!(said.starts_with("error:"), "{args:?}: {said}"),
            Some(kind) => {
                assert_eq!(said.trim_end().lines().count(), 1, "{args:?}: one line: {said}");
                let v: Value = serde_json::from_str(&said).unwrap_or_else(|_| panic!("{args:?}: not JSON: {said}"));
                assert_eq!(
                    (v["ok"].as_bool(), v["error"]["code"].as_str()),
                    (Some(false), Some(kind)),
                    "{args:?}"
                );
            }
        }
    }
}

/// Where `GHOST_SOURCES` names a file, each event a command lists, finds or shows in full is a line added to it,
/// and the ID a line says is one `open` takes; a command that changes, deletes, opens or only counts says nothing.
#[test]
fn open_takes_the_id_of_every_event_a_command_shows_and_nothing_else() {
    let env = start();
    let sources = env.path("sources.jsonl");
    let vars = [("GHOST_SOURCES", sources.as_path())];
    let said = || -> Vec<Value> {
        std::fs::read_to_string(&sources)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    let at = |day: i8, hour: i8| utc_at(civil::date(2026, 10, day), hour).as_millisecond();
    // Every kind of event there is, listed, found and read in full.
    let v = env.json_with(&["list", "--from", "2026-10-12", "--days", "7"], &vars);
    assert_eq!(ids(&v).len(), 3);
    let mut find = vec!["search", "standup"];
    find.extend(OCTOBER);
    env.json_with(&find, &vars);
    env.json_with(&["show", "home/dentist"], &vars);
    let lines = said();
    assert_eq!(lines.len(), 3 + 1 + 1, "{lines:?}");
    assert_eq!(
        lines[1],
        json!({ "app": "icloud", "id": "calendar:home/dentist", "how": "listed", "title": "Dentist", "from": "Home",
            "at": at(14, 9), "text": "Main St" })
    );
    assert_eq!(
        lines[2],
        json!({ "app": "icloud", "id": "calendar:home/trip", "how": "listed", "title": "Trip", "from": "Home",
            "at": at(16, 0) }),
        "what an event lacks is left out, and an all-day event is of its first midnight"
    );
    assert_eq!(
        (&lines[3]["id"], &lines[3]["how"]),
        (&json!("calendar:home/standup~20261013T080000Z"), &json!("listed"))
    );
    assert_eq!(
        (&lines[4]["id"], &lines[4]["how"]),
        (&json!("calendar:home/dentist"), &json!("read"))
    );

    // Each ID said is one `icloud open` takes, and without its `calendar:` one `icloud calendar open` takes: the
    // stand-in xdg-open is handed iCloud Calendar's address, and nothing is asked of iCloud.
    let asked = env.fake.log.lock().unwrap().len();
    for (n, line) in lines.iter().enumerate() {
        let said = line["id"].as_str().unwrap();
        let id = said.strip_prefix("calendar:").unwrap();
        let v = env.json_with(&["open", id], &vars);
        assert_eq!(
            v["data"],
            json!({ "id": id, "url": "https://www.icloud.com/calendar/", "opened": true })
        );
        let out = env.command_of(&["--json", "open", said]).envs(vars).output().unwrap();
        assert_eq!(code(&out), 0, "{said}: {}", stderr(&out));
        assert_eq!(serde_json::from_slice::<Value>(&out.stdout).unwrap()["data"]["id"], id);
        assert_eq!(env.opened().len(), 2 * (n + 1));
    }
    assert!(env.opened().iter().all(|url| url == "https://www.icloud.com/calendar/"));
    assert_eq!(env.fake.log.lock().unwrap().len(), asked);
    let out = env.run(&["open", "home/dentist", "--ids-only"]);
    assert_eq!((code(&out), stdout(&out).as_str()), (0, "home/dentist\n"));
    let opened = env.opened().len();

    // A command that only counts, changes, deletes, lists calendars or opens says nothing.
    env.command(&["--count", "list", "--from", "2026-10-12"])
        .envs(vars)
        .output()
        .unwrap();
    env.json_with(&["calendar", "list"], &vars);
    env.json_with(&["edit", "home/dentist", "--title", "Dentist!"], &vars);
    let added = env.json_with(
        &[
            "add",
            "--calendar",
            "home",
            "--title",
            "Lunch",
            "--start",
            "2026-10-15 12:30",
        ],
        &vars,
    );
    env.json_with(&["delete", added["data"]["id"].as_str().unwrap(), "--yes"], &vars);
    env.command(&["watch", "--max-polls", "1"]).envs(vars).output().unwrap();
    assert_eq!(said().len(), 5, "{:?}", said());

    // Refused before anything is opened: a word, a calendar's ID, an option, more than one argument, and anything
    // a terminal or a log would read as more than a name.
    for wrong in [
        &["open", "dentist"][..],
        &["open", "home"],
        &["open", "home/"],
        &["open", "/dentist"],
        &["open", "home/.."],
        &["open", "../dentist"],
        &["open", ""],
        &["open", "-x/dentist"],
        &["open", "--yes"],
        &["open", "home/den\ntist"],
        &["open", "home/den\u{1b}[2Jtist"],
        &["open", "home/dentist", "home/trip"],
        &["open", "home/dentist", "--yes"],
    ] {
        let error = env.fails(wrong);
        assert_eq!(error["code"], "usage", "{wrong:?}: {error}");
    }
    let long = format!("home/{}", "a".repeat(2000));
    assert_eq!(env.fails(&["open", &long])["code"], "usage");
    assert_eq!(env.opened().len(), opened, "nothing was opened for any of them");
    // At a terminal the same mistake is a line of text, and still exit 1.
    let out = env.run(&["--styled", "open", "dentist"]);
    assert_eq!(code(&out), 1);
    assert!(
        stderr(&out).starts_with("error: `open` takes an event's ID"),
        "{}",
        stderr(&out)
    );

    // A browser that fails, and no xdg-open at all: said, as a failure.
    let out = env
        .command(&["--json", "open", "home/dentist"])
        .env("FAKE_OPEN_EXIT", "3")
        .output()
        .unwrap();
    assert_eq!(failure(&out)["error"]["code"], "error");
    let out = env
        .command(&["--json", "open", "home/dentist"])
        .env("PATH", env.path("no-such-bin"))
        .output()
        .unwrap();
    let error = failure(&out)["error"].clone();
    assert_eq!(error["code"], "error", "{error}");
    assert!(error["message"].as_str().unwrap().contains("xdg-open"), "{error}");
}

/// With the window installed, `open` is the window, at the event when given; without it, icloud.com's page.
#[test]
fn open_starts_the_window_at_the_event_where_it_is_installed() {
    let env = start();
    let window = Path::new(env!("CARGO_MANIFEST_DIR")).join("../calendar/tests/bin/window");
    let vars = [("ICLOUD_CALENDAR_APP", window.as_path())];
    for (args, started) in [
        (&["open"][..], "window "),
        (&["open", "home/dentist"], "window open home/dentist"),
        (
            &["open", "home/standup~20261013T080000Z"],
            "window open home/standup~20261013T080000Z",
        ),
    ] {
        let before = env.opened().len();
        let out = env.command(args).envs(vars).output().unwrap();
        assert_eq!(code(&out), 0, "{args:?}: {}", stderr(&out));
        assert!(out.stdout.is_empty(), "the window prints nothing of the command's");
        assert_eq!(env.opened()[before..], [started.to_string()], "{args:?}");
    }
    // What is no event's ID starts nothing; nothing was asked of iCloud.
    assert_eq!(env.fails(&["open", "dentist"])["code"], "usage");
    assert_eq!(env.opened().len(), 3);
    assert!(env.fake.log.lock().unwrap().is_empty());
    // Without the window, `open` alone is icloud.com's page.
    let v = env.json(&["open"]);
    assert_eq!(
        v["data"],
        json!({ "url": "https://www.icloud.com/calendar/", "opened": true })
    );
}

/// `background`, the timer's: a notification for each event at its alerts (the fake's are 30 minutes before), once,
/// clicked to open it; the events read from iCloud at most every ten minutes, and kept on this computer for that.
#[test]
fn background_notifies_once_of_an_event_about_to_start() {
    let env = start();
    let now = Timestamp::now();
    let minute = |t: Timestamp| t - SignedDuration::from_secs(i64::from(t.to_zoned_datetime(TimeZone::UTC).second()));
    env.add(
        "soon",
        "-Standup",
        minute(now) + SignedDuration::from_mins(6),
        json!({"location": "Room 2"}),
    );
    env.add("later", "Lunch", minute(now) + SignedDuration::from_mins(90), json!({}));
    env.add("started", "Gym", minute(now) - SignedDuration::from_mins(5), json!({}));
    let notified = || -> Vec<Vec<String>> {
        std::fs::read_to_string(env.path("notified.log"))
            .unwrap_or_default()
            .lines()
            .map(|l| l.trim_end_matches('\t').split('\t').map(str::to_string).collect())
            .collect()
    };
    let v = env.json(&["background"]);
    assert_eq!(v["data"]["refreshed"], true, "{v}");
    assert_eq!(v["data"]["notified"].as_array().unwrap().len(), 1, "{v}");
    let sent = notified();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let line = &sent[0];
    assert_eq!(
        line[..7],
        ["--app-name", "Calendar", "-g", "󰃭", "-u", "normal", "\u{2060}-Standup"]
    );
    assert!(
        line[7].starts_with("in ") && line[7].ends_with(" · Room 2 · Home"),
        "{line:?}"
    );
    assert_eq!(line[8..], ["--exec", "icloud", "calendar", "open", "home/soon"]);
    // Once; and the next minute reads nothing from iCloud.
    let reads = |env: &Env| env.requests("GET").iter().filter(|r| r.path == "/ca/events").count();
    let before = reads(&env);
    // Run as the timer runs it: text, and none when there is nothing to say.
    // An idle tick leaves notify.json untouched (same inode = no atomic rewrite/fsync).
    use std::os::unix::fs::MetadataExt;
    let state_file = env.path("data/icloud-calendar/notify.json");
    let ino_before = std::fs::metadata(&state_file).unwrap().ino();
    let out = env.run(&["background", "--styled"]);
    assert_eq!((code(&out), out.stdout.is_empty()), (0, true), "{}", stderr(&out));
    assert_eq!(reads(&env), before);
    assert_eq!(notified().len(), 1);
    assert!(state_file.is_file());
    assert_eq!(
        std::fs::metadata(&state_file).unwrap().ino(),
        ino_before,
        "idle tick must not rewrite unchanged notify.json"
    );
    // A notifier that fails is said and tried again next minute.
    env.add("soon2", "Call", minute(now) + SignedDuration::from_mins(8), json!({}));
    let out = env
        .command(&["--json", "background", "--refresh"])
        .env("FAKE_NOTIFY_EXIT", "1")
        .output()
        .unwrap();
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stderr(&out).contains("could not notify"), "{}", stderr(&out));
    let v = env.json(&["background"]);
    assert_eq!(v["data"]["notified"][0]["id"], "home/soon2", "{v}");
    // Signed out: the kept events still notify, and the failure is said.
    env.fake.signed_out.store(true, std::sync::atomic::Ordering::SeqCst);
    let v = env.json(&["background", "--refresh"]);
    assert_eq!(v["data"]["refresh_error"], "sign_in_required", "{v}");
    // And --dry-run does nothing.
    let v = env.json(&["background", "--dry-run"]);
    assert_eq!(v["data"]["dry_run"], true, "{v}");
}

/// `background` notifies at each alert an event has in iCloud: ten minutes before only a timed event with none, and
/// an all-day event only at an alert of its own.
#[test]
fn background_follows_each_events_own_alerts() {
    let env = start();
    let now = Timestamp::now();
    let minute = |t: Timestamp| t - SignedDuration::from_secs(i64::from(t.to_zoned_datetime(TimeZone::UTC).second()));
    let before =
        |minutes: i64| json!({"before": true, "weeks": 0, "days": 0, "hours": 0, "minutes": minutes, "seconds": 0});
    // No alert: ten minutes before.
    env.add(
        "plain",
        "Plain",
        minute(now) + SignedDuration::from_mins(6),
        json!({"_alarms": []}),
    );
    // An hour before, reached ten minutes ago.
    env.add(
        "hour",
        "Hour ahead",
        minute(now) + SignedDuration::from_mins(50),
        json!({"_alarms": [before(60)]}),
    );
    // Five minutes before, three minutes away: not yet, and not at ten minutes either.
    env.add(
        "five",
        "Five ahead",
        minute(now) + SignedDuration::from_mins(8),
        json!({"_alarms": [before(5)]}),
    );
    // All day tomorrow (UTC here): one with an alert reached a minute ago, one with none.
    let tomorrow = now.to_zoned_datetime(TimeZone::UTC).date() + 1.day();
    let day = |d: civil::Date| {
        json!([
            d.strftime("%Y%m%d").to_string().parse::<u32>().unwrap(),
            d.year(),
            d.month(),
            d.day(),
            0,
            0,
            0
        ])
    };
    let midnight = utc_at(tomorrow, 0);
    let until = midnight.duration_since(now).as_mins() + 1;
    for (guid, title, alarms) in [
        ("fair", "Fair", json!([before(until)])),
        ("holiday", "Holiday", json!([])),
    ] {
        let e = fake::event(
            guid,
            title,
            day(tomorrow),
            day(tomorrow + 1.day()),
            json!({"allDay": true, "tz": null, "_alarms": alarms}),
        );
        env.fake.events.lock().unwrap().insert(guid.into(), e);
    }
    let v = env.json(&["background"]);
    let mut ids: Vec<&str> = v["data"]["notified"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, ["home/fair", "home/hour", "home/plain"], "{v}");
    let sent = std::fs::read_to_string(env.path("notified.log")).unwrap();
    assert!(sent.contains("Fair\ttomorrow · all day · Home"), "{sent}");
    // The alerts were read once each; the next minute reads none again, and sends nothing twice.
    let details = |env: &Env| {
        env.requests("GET")
            .iter()
            .filter(|r| r.path.starts_with("/ca/eventdetail"))
            .count()
    };
    let read = details(&env);
    let v = env.json(&["background"]);
    assert_eq!(v["data"]["notified"], json!([]), "{v}");
    assert_eq!(details(&env), read);
}

#[test]
fn help_and_version_work_for_every_command() {
    let env = start();
    let help = |args: &[&str]| {
        let out = env.run(args);
        assert_eq!(code(&out), 0, "{args:?}: {}", stderr(&out));
        assert!(!out.stdout.is_empty(), "{args:?} printed nothing");
        stdout(&out)
    };
    let top = help(&["--help"]);
    for command in [
        "list", "search", "show", "add", "edit", "delete", "sync", "watch", "open", "calendar",
    ] {
        assert!(top.contains(&format!("\n  {command} ")), "{command} in {top}");
    }
    let calendar = help(&["calendar", "--help"]);
    assert!(calendar.contains("\n  list "), "{calendar}");
    assert!(help(&["list", "--help"]).contains("Examples:\n  icloud calendar "));
    let show = help(&["show", "--help"]);
    assert!(
        show.contains("JSON (data):") && show.contains("sign_in_required"),
        "{show}"
    );
    assert!(help(&["watch", "--help"]).contains("--minutes-before"));
    // Help asks nothing of iCloud.
    assert!(env.fake.log.lock().unwrap().is_empty());
}

/// An event added after the watch started is read again when iCloud pushes, and its lead is said at the moment it
/// is reached (a lead of 0: as the event starts), not at the next look, an hour away.
#[test]
fn watch_reads_again_on_a_push_and_says_a_lead_on_the_second() {
    use icloud_app::fake_push::FakePush;
    let env = start();
    let push = FakePush::start();
    // Shift the mock clock so the next whole minute is ~3s away instead of waiting up to 65s.
    let real_now = Timestamp::now();
    let begins = (real_now.as_second() + 5).div_euclid(60) * 60 + 60;
    let offset_ms = (begins - 3 - real_now.as_second()) * 1000;
    let mut child = env
        .command(&[
            "watch",
            "--interval",
            "3600",
            "--max-polls",
            "4",
            "--minutes-before",
            "0",
        ])
        .env("ICLOUD_PUSH_MOCK_URL", &push.url)
        .env("ICLOUD_CALENDAR_CLOCK_OFFSET_MS", offset_ms.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    assert!(push.wait_for(20, |s| s.registrations.len() == 1), "registered");
    assert_eq!(push.state.lock().unwrap().registrations[0], ["com.me.cal"]);
    // Looks: the first, one as push came up; then the push, then the lead.
    let reads = || {
        env.requests("GET")
            .iter()
            .filter(|r| r.path.contains("/ca/events"))
            .count()
    };
    let t = std::time::Instant::now();
    while reads() < 2 && t.elapsed().as_secs() < 20 {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let starts = Timestamp::from_second(begins).unwrap();
    env.add("pushed", "Pushed", starts, json!({}));
    assert_eq!(push.push("com.me.cal"), 1);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let ended = Timestamp::now() + SignedDuration::from_millis(offset_ms);
    let _ = child.kill();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let line: Value = serde_json::from_str(stdout(&out).trim_end()).unwrap();
    assert_eq!(
        (line["title"].as_str(), line["at"].as_i64()),
        (Some("Pushed"), Some(begins * 1000))
    );
    assert!(line["text"].as_str().unwrap().contains("starting now"), "{line}");
    let late = ended.duration_since(starts);
    assert!(
        late >= SignedDuration::ZERO && late < SignedDuration::from_secs(5),
        "said {late} after the event started"
    );
}

#[test]
fn sync_mirrors_events_to_monthly_markdown_and_prunes_stale_months() {
    use std::os::unix::fs::PermissionsExt;
    let env = start();

    // --dry-run touches neither iCloud nor disk.
    let dry = env.json(&["sync", "--dry-run"]);
    assert_eq!(dry["data"]["dry_run"], true);
    assert!(!env.path("home/Calendar/iCloud").exists());
    assert!(env.fake.log.lock().unwrap().is_empty());

    // Default --dir resolves to ~/Calendar/iCloud; GHOST_SOURCES is untouched.
    let sources = env.path("sources.jsonl");
    let v = env.json_with(
        &["sync", "--from", "2026-10-01", "--days", "61"],
        &[("GHOST_SOURCES", &sources)],
    );
    assert!(!sources.exists(), "sync must not write GHOST_SOURCES");
    let mirror = env.path("home/Calendar/iCloud");
    assert_eq!(v["data"]["dir"], mirror.to_str().unwrap());
    assert_eq!(v["data"]["from"], "2026-10-01");
    assert_eq!(v["data"]["to"], "2026-11-30");
    assert_eq!(v["data"]["days"], 61);
    assert_eq!(v["data"]["events"], 3);
    assert_eq!(v["data"]["months"], json!(["2026-10"]));
    assert_eq!(v["data"]["written"], 1);
    assert_eq!(v["data"]["removed"], 0);

    // Permissions: 0700 dir, 0600 files.
    assert_eq!(std::fs::metadata(&mirror).unwrap().permissions().mode() & 0o777, 0o700);
    let oct_path = mirror.join("2026-10.md");
    let status_path = mirror.join("_status.json");
    assert_eq!(
        std::fs::metadata(&oct_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(&status_path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let oct = std::fs::read_to_string(&oct_path).unwrap();
    for expected in [
        "month: \"2026-10\"\n",
        "# 2026-10\n",
        "## Tue 2026-10-13\n",
        "- **08:00–08:15** Standup (recurring, read-only) — *Home*\n",
        "  - ID: `home/standup~20261013T080000Z`\n",
        "## Wed 2026-10-14\n",
        "- **09:00–10:00** Dentist — *Home*\n",
        "  - Location: Main St\n",
        "  - Notes: bring forms\n",
        "  - ID: `home/dentist`\n",
        "## Fri 2026-10-16\n",
        "- **all day (2026-10-16 to 2026-10-17)** Trip — *Home*\n",
        "  - ID: `home/trip`\n",
    ] {
        assert!(oct.contains(expected), "{expected:?} missing in:\n{oct}");
    }
    let status: Value = serde_json::from_str(&std::fs::read_to_string(&status_path).unwrap()).unwrap();
    assert_eq!(status["events"], 3);
    assert_eq!(status["months"], json!(["2026-10"]));

    // Stale month files outside the synced range are pruned; unrelated files stay.
    let stale = mirror.join("2025-01.md");
    let unrelated = mirror.join("notes.md");
    std::fs::write(&stale, "old month").unwrap();
    std::fs::write(&unrelated, "keep me").unwrap();
    let v = env.json(&["sync", "--from", "2026-10-01", "--days", "31"]);
    assert_eq!(
        (v["data"]["written"].as_u64(), v["data"]["removed"].as_u64()),
        (Some(0), Some(1))
    );
    assert!(!stale.exists());
    assert!(unrelated.exists());

    // Syncing a range with no October events prunes 2026-10.md.
    let v = env.json(&["sync", "--from", "2026-11-01", "--days", "30"]);
    assert_eq!(v["data"]["events"], 0);
    assert_eq!(v["data"]["removed"], 1);
    assert!(!oct_path.exists());

    // Default window (30 days back to 180 days ahead) into a custom --dir picks up an event today.
    let today = utc_day(0);
    env.add("today-ev", "Today Sync Test", utc_at(today, 14), json!({}));
    let custom = env.path("custom-cal");
    let v = env.json(&["sync", "--dir", custom.to_str().unwrap()]);
    let ym = today.strftime("%Y-%m").to_string();
    assert_eq!(v["data"]["days"], 211);
    assert!(custom.join(format!("{ym}.md")).is_file());
    assert!(
        std::fs::read_to_string(custom.join(format!("{ym}.md")))
            .unwrap()
            .contains("Today Sync Test")
    );

    // Usage and signed-out error checks.
    assert_eq!(env.fails(&["sync", "--days", "0"])["code"], "usage");
    env.fake.signed_out.store(true, Ordering::SeqCst);
    assert_eq!(env.fails(&["sync"])["code"], "sign_in_required");
}

#[test]
fn add_defaults_to_first_writable_calendar_and_accepts_name() {
    let env = start();
    // Omitting --calendar picks the first writable calendar ("home").
    let v = env.json(&["add", "--title", "Coffee", "--start", "2026-10-16 10:00"]);
    let id = v["data"]["id"].as_str().unwrap();
    assert!(id.starts_with("home/"), "{id}");
    // Passing --calendar by name ("Home", case-insensitive) resolves to its ID.
    let v = env.json(&[
        "add",
        "--calendar",
        "Home",
        "--title",
        "Dinner",
        "--start",
        "2026-10-16 19:00",
    ]);
    let id = v["data"]["id"].as_str().unwrap();
    assert!(id.starts_with("home/"), "{id}");
}
