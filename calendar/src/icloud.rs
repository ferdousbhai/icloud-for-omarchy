//! iCloud Calendar through icloud.com's own calendar web service, signed in through
//! icloud-session: the one iCloud web sign-in every app on this machine shares (`session/`). Its
//! client fetches the cookies, client parameters and `webservices` from icloud-sessiond's D-Bus
//! `Session()`, sends each request to Apple with them, hands rotated cookies back and reports a
//! refused session, so there is no password, token or sign-in of this tool's own.
//! (From Cloud Calendar v0.5.0 `crates/cloud-calendar-api/src/icloud.rs`.)
//!
//! Apple doesn't document this service. What is used here, and where it comes from:
//!
//! - Base URL `webservices["calendar"] + "/ca"`; reads `GET /ca/allcollections` (calendars:
//!   `Collection[]` with `guid`, `title`, `color`, `readOnly`, `ctag`), `GET /ca/events`
//!   (`Event[]` over `startDate`..`endDate`, both inclusive, as `YYYY-MM-DD`, with `lang` and
//!   `usertz`) and `GET /ca/eventdetail/{pGuid}/{guid}` (`Event[0]`, with its `etag`).
//!   Source: timlaing/pyicloud `pyicloud/services/calendar.py` (commit 850e0ea, 2026-08-31);
//!   picklepete/pyicloud `pyicloud/services/calendar.py` (09fb9ba) for the original reads.
//! - Adding: `POST /ca/events/{pGuid}/{guid}` with `{Event, Invitee, Alarm, ClientState:
//!   {Collection: [{guid, ctag}]}}`, `ctag` from a fresh `allcollections`, `etag` empty, query
//!   `startDate`/`endDate` covering the event. Deleting: the same URL with
//!   `methodOverride=DELETE&ifMatch=<etag>` and an empty `Event`. Sources: timlaing/pyicloud
//!   `add_event`/`remove_event` (above); ai-ecoverse/skills `skills/icloud/references/api-notes.md`
//!   (a write made 2026-08-24) for the query window and all-day encoding.
//! - Changing: the same URL with `methodOverride=PUT&ifMatch=<etag>` and the whole event. Source:
//!   ElyaConrad/iCloud-API `resources/apps/Calendar.js` `changeEvent`/`__event` (commit c284671,
//!   2017); no newer client does it, so this is the least established call here.
//! - One event in full is the same `eventdetail`: beside `Event` it answers `Invitee` (`commonName`, `email`,
//!   `inviteeStatus`, `isOrganizer`), `Alarm` (`measurement`) and `Recurrence`, each naming its event in `pGuid`; a
//!   rule names its series, and the event names the rule in `recurrence`. A repeating event is listed as its
//!   occurrences, each with a guid of its own (`<series guid>__<start>`), which `eventdetail` reads too (seen in
//!   answers of 2026-12-04; timlaing/pyicloud for the alarm's and the invitee's fields).
//! - Dates are `[YYYYMMDD, year, month, day, hour, minute, n]`; `n` is minutes since midnight on
//!   a start, and not to be trusted on a returned end (ai-ecoverse notes), so only the first six
//!   are read. A timed event's wall-clock times are in its `tz` (timlaing/pyicloud:
//!   "Apple sends wall-clock time with the zone carried separately on the event"); an all-day
//!   event has `tz` null and an exclusive end date, `duration` = days × 1440 (ai-ecoverse notes).
//!
//! Not established from any source, so not relied on: how a whole series is changed or deleted
//! (`/this` and `/future` exist per ElyaConrad, but not "the whole series"), so repeating iCloud
//! events are read-only here.
//!
//! Nor is how icloud.com names a series among its occurrences when one is read by the series' own guid: an event
//! that says it repeats (`recurrence`, `recurrenceMaster`) is refused a change or a delete whatever ID it was
//! asked for by.
//!
//! IDs: a calendar is `<pGuid>`, an event `<pGuid>/<guid>` (`ids.rs`).

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, civil};
use serde_json::{Value, json};

use icloud_app::SessionTransport;

use crate::error::{Error, Result};
use crate::ids;
use crate::types::*;

/// What an icloud-session error means here: a 404 is an event or a calendar that is gone, a 412 an event that
/// changed between its read and its write, and anything else the session's own failure, reported as every iCloud
/// tool reports it.
pub fn session_error(e: icloud_session::Error) -> Error {
    use icloud_session::Error as S;
    match e {
        S::Http { status: 404, .. } => Error::NotFound("no such event or calendar (deleted elsewhere?)".into()),
        S::Http { status: 409 | 412, .. } => {
            Error::Conflict("the event changed elsewhere while it was being saved; read it again and retry".into())
        }
        e => Error::Session(e),
    }
}

/// An answer of iCloud's that this version cannot read.
fn unreadable(what: impl AsRef<str>) -> Error {
    Error::BadResponse(format!("iCloud: {}", what.as_ref()))
}

/// The events of a `/ca/events` answer. For a range with none iCloud answers `{}` (seen 2026-12-31); one that is
/// otherwise the calendar's own (it names a `Collection`, an `Alarm`, ...) counts as none too.
fn event_list(data: &Value) -> Result<Vec<Value>> {
    const BESIDE: [&str; 5] = ["Collection", "Alarm", "Invitee", "Recurrence", "ChangeSet"];
    match &data["Event"] {
        Value::Array(list) => Ok(list.clone()),
        Value::Null
            if data
                .as_object()
                .is_some_and(|o| o.is_empty() || BESIDE.iter().any(|key| o.contains_key(*key))) =>
        {
            Ok(Vec::new())
        }
        _ => Err(unreadable("unexpected answer to /ca/events (no Event)")),
    }
}

/// Why a repeating event is not changed or deleted here.
fn repeating(action: &str) -> Error {
    Error::ReadOnly(format!(
        "this is a repeating event, which `icloud calendar` can't {action} yet: icloud.com's way of changing a whole series isn't established; use the Calendar app or icloud.com"
    ))
}

/// The calendars and events of the signed-in account. Connects to icloud-sessiond on its first request.
#[derive(Default)]
pub struct ICloud {
    transport: SessionTransport,
}

/// The local time zone's IANA name and zone: `TZ` when set (as for every other program),
/// else the system's, which is UTC with no /etc/localtime (localtime(5); Omarchy leaves it out
/// until a zone is picked).
pub fn zone() -> Result<(String, TimeZone)> {
    let system = || {
        if std::fs::symlink_metadata("/etc/localtime").is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            return Ok("UTC".to_string());
        }
        tz_name("/etc/localtime").ok_or_else(|| {
            Error::Other("this computer's time zone is unknown (/etc/localtime names no zone of zoneinfo)".into())
        })
    };
    let name = match std::env::var("TZ").ok().as_deref().and_then(tz_name) {
        Some(name) => name,
        // TZ unset, or a value with no IANA name in it (POSIX rules such as `EST5EDT`): the
        // system's own zone, as the C library falls back to.
        None => system()?,
    };
    let tz = TimeZone::get(&name).map_err(|_| {
        Error::Other(format!(
            "\"{name}\" isn't a known time zone (an IANA name such as Europe/London)"
        ))
    })?;
    Ok((name, tz))
}

/// The IANA name a `TZ` value names, as the C library reads it: a leading `:` is dropped, a path
/// names the zone after `zoneinfo/` (a link such as /etc/localtime is followed for it), and a
/// bare value counts only if it is an IANA name.
pub fn tz_name(value: &str) -> Option<String> {
    let v = value.trim().trim_start_matches(':');
    if v.is_empty() {
        return None;
    }
    if v.starts_with('/') {
        let named = |p: &str| {
            p.split_once("zoneinfo/")
                .map(|(_, name)| name.to_string())
                .filter(|n| TimeZone::get(n).is_ok())
        };
        return named(v).or_else(|| named(&std::fs::canonicalize(v).ok()?.to_string_lossy()));
    }
    TimeZone::get(v).is_ok().then(|| v.to_string())
}

/// Apple's date array for a wall-clock time.
pub fn apple_date(t: civil::DateTime) -> Value {
    let minutes = i32::from(t.hour()) * 60 + i32::from(t.minute());
    let ymd = i32::from(t.year()) * 10000 + i32::from(t.month()) * 100 + i32::from(t.day());
    json!([ymd, t.year(), t.month(), t.day(), t.hour(), t.minute(), minutes])
}

/// The wall-clock time in an Apple date array (its first six fields).
pub fn read_apple_date(v: &Value) -> Option<civil::DateTime> {
    let a = v.as_array()?;
    let n = |i: usize| a.get(i)?.as_i64();
    let small = |i: usize| i8::try_from(n(i)?).ok();
    civil::DateTime::new(
        i16::try_from(n(1)?).ok()?,
        small(2)?,
        small(3)?,
        small(4)?,
        small(5)?,
        0,
        0,
    )
    .ok()
}

/// An event's start and end from its date arrays, `allDay` and `tz`.
pub fn event_span(e: &Value, local: &TimeZone) -> Result<(Time, Time)> {
    let bad = |what: &str| unreadable(format!("an event's {what} wasn't understood"));
    let start = read_apple_date(&e["startDate"]).ok_or_else(|| bad("start"))?;
    let end = read_apple_date(&e["endDate"]).ok_or_else(|| bad("end"))?;
    if e["allDay"] == json!(true) {
        let (s, x) = (start.date(), end.date());
        let next = s.tomorrow().map_err(|_| bad("start date"))?;
        return Ok((Time::Date(s), Time::Date(x.max(next))));
    }
    let zone = match e["tz"].as_str().filter(|z| !z.is_empty()) {
        Some(z) => TimeZone::get(z).map_err(|_| bad(&format!("time zone ({z})")))?,
        // No zone: a floating time, read in your own.
        None => local.clone(),
    };
    let at = |t: civil::DateTime| {
        zone.to_ambiguous_timestamp(t)
            .compatible()
            .map(Time::At)
            .map_err(|_| bad("time"))
    };
    let (s, x) = (at(start)?, at(end)?);
    Ok((s, x.max(s)))
}

/// The date arrays, `duration`, `allDay` and `tz` for a span, written in `local`.
fn span_fields(start: &Time, end: &Time, local: &(String, TimeZone)) -> serde_json::Map<String, Value> {
    let mut m = serde_json::Map::new();
    let (s, e, all_day, duration) = match (start, end) {
        (Time::Date(s), Time::Date(e)) => {
            let midnight = |d: &civil::Date| d.to_datetime(civil::Time::midnight());
            (midnight(s), midnight(e), true, i64::from((*e - *s).get_days()) * 1440)
        }
        _ => {
            let wall = |t: &Time| local.1.to_datetime(t.instant());
            (
                wall(start),
                wall(end),
                false,
                end.instant().duration_since(start.instant()).as_mins(),
            )
        }
    };
    for (k, v) in [("startDate", s), ("localStartDate", s)] {
        m.insert(k.into(), apple_date(v));
    }
    for (k, v) in [("endDate", e), ("localEndDate", e)] {
        m.insert(k.into(), apple_date(v));
    }
    m.insert("allDay".into(), json!(all_day));
    m.insert("duration".into(), json!(duration));
    m.insert("tz".into(), if all_day { Value::Null } else { json!(local.0) });
    m
}

/// An alarm of `/ca/eventdetail`: its `measurement` is how long before (`before` true) or after the event it goes
/// off, in weeks, days, hours, minutes and seconds (timlaing/pyicloud `AlarmMeasurement`).
fn alarm_of(alarm: &Value) -> Option<Alarm> {
    let m = alarm["measurement"].as_object()?;
    let n = |k: &str| m.get(k).and_then(Value::as_i64).unwrap_or(0);
    let minutes = n("weeks") * 10_080 + n("days") * 1_440 + n("hours") * 60 + n("minutes") + n("seconds") / 60;
    Some(Alarm {
        minutes_before: if m.get("before") == Some(&json!(false)) {
            -minutes
        } else {
            minutes
        },
        how: alarm["messageType"]
            .as_str()
            .map(str::trim)
            .filter(|how| !how.is_empty())
            .map(str::to_string),
    })
}

/// How an event repeats, from a rule of `/ca/eventdetail`'s `Recurrence`: Apple's own words for it
/// (`localizedRecurrenceRuleDisplayString`: "Repeats every 2 weeks", in the `lang` asked for), which say all of it;
/// without them an iCalendar rule of what is read here, its `freq`, `interval` (above one), `count` and `until` (a
/// date array). Seen in an answer of 2026-12-04: `guid`, `pGuid`, `freq`, `interval`, `weekStart`,
/// `recurrenceMasterStartDate` and the words; `count` and `until` are ElyaConrad/iCloud-API's.
fn rule_text(rule: &Value) -> Option<String> {
    let words = rule["localizedRecurrenceRuleDisplayString"]
        .as_str()
        .map(str::trim)
        .filter(|words| !words.is_empty());
    if let Some(words) = words {
        return Some(words.to_string());
    }
    let freq = rule["freq"].as_str().map(str::trim).filter(|f| !f.is_empty())?;
    let mut parts = vec![format!("FREQ={}", freq.to_uppercase())];
    if let Some(n) = rule["interval"].as_i64().filter(|n| *n > 1) {
        parts.push(format!("INTERVAL={n}"));
    }
    if let Some(n) = rule["count"].as_i64().filter(|n| *n > 0) {
        parts.push(format!("COUNT={n}"));
    }
    if let Some(until) = read_apple_date(&rule["until"]) {
        parts.push(format!("UNTIL={}", until.strftime("%Y%m%d")));
    }
    Some(parts.join(";"))
}

/// Whether an event of `/ca/events` or `/ca/eventdetail` says it repeats: it names its rule, or is its series' first.
fn repeats(e: &Value) -> bool {
    e["recurrence"].as_str().is_some_and(|r| !r.is_empty()) || e["recurrenceMaster"] == json!(true)
}

fn upper_uuid() -> String {
    // A version-4 GUID, upper-case like Apple's own.
    icloud_session::uuid::Uuid::new_v4()
        .hyphenated()
        .to_string()
        .to_uppercase()
}

fn percent(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// The path of an event's read (`eventdetail`) or write (`events`): the calendar's guid and the event's are each one
/// segment of it, whatever they hold. A guid is the UID an invitation or an import brought, which may have a `/`, a
/// `?` or a `#` in it, and none of those may end the path or begin a query.
fn event_path(kind: &str, pguid: &str, guid: &str) -> String {
    format!("{kind}/{}/{}", percent(pguid), percent(guid))
}

fn query(params: &[(&str, String)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{k}={}", percent(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn day(d: civil::Date) -> String {
    d.strftime("%Y-%m-%d").to_string()
}

impl ICloud {
    fn base(&self) -> Result<String> {
        let url = self
            .transport
            .service_url("calendar")
            .map_err(session_error)?
            .ok_or_else(|| Error::Other("iCloud offers no Calendar service for this account".into()))?;
        Ok(format!("{}/ca", url.trim_end_matches('/')))
    }

    fn get(&self, path: &str, params: &[(&str, String)]) -> Result<Value> {
        let url = format!("{}/{path}?{}", self.base()?, query(params));
        self.transport
            .with(|s| s.get(&url).and_then(|r| r.json()))
            .map_err(session_error)
    }

    fn post(&self, path: &str, params: &[(&str, String)], body: &Value) -> Result<Value> {
        let url = format!("{}/{path}?{}", self.base()?, query(params));
        let r = self
            .transport
            .with(|s| s.post_json(&url, body))
            .map_err(session_error)?;
        Ok(serde_json::from_slice(&r.body).unwrap_or(Value::Null))
    }

    fn common(&self, zone: &str, from: civil::Date, to: civil::Date) -> Vec<(&'static str, String)> {
        vec![
            ("lang", "en-us".into()),
            ("usertz", zone.into()),
            ("startDate", day(from)),
            ("endDate", day(to)),
        ]
    }

    fn collections(&self) -> Result<Vec<Value>> {
        let (zone, tz) = zone()?;
        let today = tz.to_datetime(Timestamp::now()).date();
        let data = self.get("allcollections", &self.common(&zone, today, today))?;
        data["Collection"]
            .as_array()
            .cloned()
            .ok_or_else(|| unreadable("unexpected answer to /ca/allcollections (no Collection)"))
    }

    fn calendar_of(&self, c: &Value) -> Option<Calendar> {
        let guid = c["guid"].as_str().filter(|g| !g.is_empty())?;
        Some(Calendar {
            id: guid.to_string(),
            name: c["title"].as_str().unwrap_or(guid).to_string(),
            color: c["color"]
                .as_str()
                .filter(|c| c.starts_with('#'))
                .map(|c| c.chars().take(7).collect()),
            writable: c["readOnly"] != json!(true),
        })
    }

    /// `(pGuid, guid)` of an event ID that is to be changed or deleted (`action`), refusing occurrences of a
    /// repeating event before anything is read.
    pub fn event_ref<'a>(&self, id: &'a str, action: &str) -> Result<(&'a str, &'a str)> {
        let (pguid, guid, occurrence) = self.event_parts(id)?;
        if occurrence.is_some() {
            return Err(repeating(action));
        }
        Ok((pguid, guid))
    }

    fn ctag(&self, pguid: &str) -> Result<Value> {
        let c = self
            .collections()?
            .into_iter()
            .find(|c| c["guid"] == json!(pguid))
            .ok_or_else(|| Error::NotFound(format!("no calendar {pguid} (see `icloud calendar calendar list`)")))?;
        if c["readOnly"] == json!(true) {
            return Err(Error::ReadOnly(format!(
                "the calendar {} is read-only",
                c["title"].as_str().unwrap_or(pguid)
            )));
        }
        Ok(c["ctag"].clone())
    }

    /// The event as `/ca/eventdetail` has it, and the whole answer (its alarms, invitees and rule beside it).
    fn read(&self, pguid: &str, guid: &str) -> Result<(Value, Value)> {
        let (zone, _) = zone()?;
        let data = self.get(
            &event_path("eventdetail", pguid, guid),
            &[("lang", "en-us".into()), ("usertz", zone)],
        )?;
        let event = data["Event"]
            .get(0)
            .cloned()
            .ok_or_else(|| Error::NotFound("no such event (deleted elsewhere?)".into()))?;
        Ok((event, data))
    }

    /// `read`, with the etag a write needs, for an event that is to be changed or deleted (`action`): one that
    /// says it repeats is refused, whatever ID it was asked for by.
    fn detail(&self, pguid: &str, guid: &str, action: &str) -> Result<(Value, Value, String)> {
        let (event, data) = self.read(pguid, guid)?;
        if repeats(&event) {
            return Err(repeating(action));
        }
        let etag = event["etag"]
            .as_str()
            .filter(|e| !e.is_empty())
            .ok_or_else(|| unreadable("the event came without an etag"))?
            .to_string();
        Ok((event, data, etag))
    }

    /// `(pGuid, guid, the occurrence's start)` of an event ID.
    fn event_parts<'a>(&self, id: &'a str) -> Result<(&'a str, &'a str, Option<&'a str>)> {
        ids::event_parts(id).ok_or_else(|| {
            Error::usage(format!(
                "{id:?} isn't an event's ID (<calendar>/<event>, as the listings print them)"
            ))
        })
    }

    /// Drops the cached iCloud session so the next request reconnects fresh.
    pub fn reset(&self) {
        self.transport.reset();
    }

    /// The account's calendars, by name.
    pub fn calendars(&self) -> Result<Vec<Calendar>> {
        let mut list: Vec<Calendar> = self.collections()?.iter().filter_map(|c| self.calendar_of(c)).collect();
        list.sort_by_cached_key(|c| c.name.to_lowercase());
        Ok(list)
    }

    /// Events overlapping the range, repeating ones as their occurrences, in start order.
    pub fn events(&self, range: &Range) -> Result<Vec<Event>> {
        let calendars = self.calendars()?;
        self.events_with_calendars(range, &calendars)
    }

    /// [`events`](Self::events) reusing an already-fetched calendar list.
    pub fn events_with_calendars(&self, range: &Range, calendars: &[Calendar]) -> Result<Vec<Event>> {
        let (zone, tz) = zone()?;
        let from = tz.to_datetime(range.start).date();
        let to = tz
            .to_datetime(range.end - SignedDuration::from_secs(1))
            .date()
            .max(from);
        let data = self.get("events", &self.common(&zone, from, to))?;
        let list = event_list(&data)?;
        let mut out = Vec::new();
        for e in &list {
            let (Some(pguid), Some(guid)) = (e["pGuid"].as_str(), e["guid"].as_str()) else {
                continue;
            };
            let (start, end) = event_span(e, &tz)?;
            if !range.overlaps(&start, &end) {
                continue;
            }
            let recurring = repeats(e);
            let suffix = if recurring {
                ids::occurrence_suffix(&start)
            } else {
                String::new()
            };
            let cal = calendars.iter().find(|c| c.id == pguid);
            let text = |k: &str| {
                e[k].as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            };
            out.push(Event {
                id: format!("{pguid}/{guid}{suffix}"),
                calendar_id: pguid.to_string(),
                calendar: cal.map(|c| c.name.clone()).unwrap_or_else(|| pguid.to_string()),
                color: cal.and_then(|c| c.color.clone()),
                title: text("title").unwrap_or_else(|| "(no title)".into()),
                all_day: start.is_date(),
                start,
                end,
                location: text("location"),
                notes: text("description"),
                recurring,
            });
        }
        out.sort_by_cached_key(Event::sort_key);
        Ok(out)
    }

    /// Only the alarms of one event (skips the extra `/ca/allcollections` round trip).
    pub fn event_alarms(&self, id: &str) -> Result<Vec<i64>> {
        let (pguid, guid, _) = self.event_parts(id)?;
        let (_, data) = self.read(pguid, guid)?;
        Ok(data["Alarm"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|x| x["pGuid"].as_str() == Some(guid))
            .filter_map(alarm_of)
            .map(|a| a.minutes_before)
            .collect())
    }

    /// One event in full, by the ID a listing gave it: an occurrence of a repeating event with that occurrence's
    /// own start and end.
    pub fn event(&self, id: &str) -> Result<EventDetail> {
        let (pguid, guid, occurrence) = self.event_parts(id)?;
        let (_, tz) = zone()?;
        let (e, data) = self.read(pguid, guid)?;
        let mut span = event_span(&e, &tz)?;
        // What came back may be the series as it began: the occurrence asked for starts when its ID says.
        if let Some(start) = occurrence.and_then(ids::occurrence_start) {
            span = moved_span(span, start);
        }
        let cal_id = pguid.to_string();
        // The calendar's name is a second read; without it the event is shown under the calendar's own id.
        let cal = self
            .calendars()
            .ok()
            .and_then(|list| list.into_iter().find(|c| c.id == cal_id));
        let field = |k: &str| {
            e[k].as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        // The answer's alarms, invitees and rules are every event's it names; this event's carry its guid.
        let mine = |k: &str| {
            data[k]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|x| x["pGuid"].as_str() == Some(guid))
                .cloned()
                .collect::<Vec<Value>>()
        };
        // A rule is its series': the event names it (`recurrence`), and an occurrence has a guid of its own.
        let rules = data["Recurrence"].as_array().cloned().unwrap_or_default();
        let rule = rules
            .iter()
            .find(|r| r["guid"].is_string() && r["guid"] == e["recurrence"])
            .or_else(|| rules.iter().find(|r| r["pGuid"].as_str() == Some(guid)))
            .and_then(rule_text);
        let recurring = occurrence.is_some() || rule.is_some() || repeats(&e);
        let attendees = mine("Invitee")
            .iter()
            .map(|i| Attendee {
                name: i["commonName"]
                    .as_str()
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .map(str::to_string),
                email: i["email"]
                    .as_str()
                    .map(str::trim)
                    .filter(|a| !a.is_empty())
                    .map(str::to_string),
                answer: answer(i["inviteeStatus"].as_str().unwrap_or_default()),
                organizer: i["isOrganizer"] == json!(true),
            })
            .collect();
        let alarms = mine("Alarm").iter().filter_map(alarm_of).collect();
        Ok(EventDetail {
            event: Event {
                id: id.to_string(),
                calendar_id: cal_id,
                calendar: cal
                    .as_ref()
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| pguid.to_string()),
                color: cal.and_then(|c| c.color),
                title: field("title").unwrap_or_else(|| "(no title)".into()),
                all_day: span.0.is_date(),
                start: span.0,
                end: span.1,
                location: field("location"),
                notes: field("description"),
                recurring,
            },
            repeat: rule,
            attendees,
            alarms,
            link: field("url"),
        })
    }

    /// Adds an event; returns its ID.
    pub fn create(&self, event: &NewEvent) -> Result<String> {
        if event.title.trim().is_empty() {
            return Err(Error::usage("an event needs a title"));
        }
        check_span(&event.start, &event.end)?;
        let local = zone()?;
        let pguid = event.calendar_id.as_str();
        if pguid.trim().is_empty() || pguid.contains('/') || pguid == "." || pguid == ".." {
            return Err(Error::usage(format!(
                "{pguid:?} isn't a calendar's ID (see `icloud calendar calendar list`)"
            )));
        }
        let ctag = self.ctag(pguid)?;
        let guid = upper_uuid();
        let now = apple_date(local.1.to_datetime(Timestamp::now()));
        let mut ev = json!({
            "title": event.title, "icon": 0, "pGuid": pguid, "guid": guid,
            "createdDate": now, "lastModifiedDate": now,
            "extendedDetailsAreIncluded": true, "recurrenceException": false, "recurrenceMaster": false,
            "hasAttachments": false, "readOnly": false, "transparent": false,
            "birthdayIsYearlessBday": false, "birthdayShowAsCompany": false, "shouldShowJunkUIWhenAppropriate": false,
            "location": event.location.clone().unwrap_or_default(), "url": "", "description": event.notes.clone().unwrap_or_default(),
            "etag": "", "alarms": [], "attachments": [], "invitees": [], "changeRecurring": null,
        });
        ev.as_object_mut()
            .unwrap()
            .extend(span_fields(&event.start, &event.end, &local));
        let body = json!({ "Event": ev, "Invitee": [], "Alarm": [], "ClientState": { "Collection": [{ "guid": pguid, "ctag": ctag }], "fullState": false } });
        let (from, to) = (
            local.1.to_datetime(event.start.instant()).date(),
            local.1.to_datetime(event.end.instant()).date(),
        );
        self.post(
            &event_path("events", pguid, &guid),
            &self.common(&local.0, from, to),
            &body,
        )?;
        Ok(format!("{pguid}/{guid}"))
    }

    /// Changes an event; returns its ID.
    pub fn update(&self, id: &str, change: &EventChange) -> Result<String> {
        if change.title.as_deref().is_some_and(|t| t.trim().is_empty()) {
            return Err(Error::usage("an event's title can't be empty"));
        }
        let (pguid, guid) = self.event_ref(id, "change")?;
        let local = zone()?;
        let (mut ev, detail, etag) = self.detail(pguid, guid, "change")?;
        let (start, end) = event_span(&ev, &local.1)?;
        let (s, e) = if change.moves() {
            changed_span(change, start, end)?
        } else {
            (start, end)
        };
        let o = ev
            .as_object_mut()
            .ok_or_else(|| unreadable("the event wasn't understood"))?;
        if let Some(t) = &change.title {
            o.insert("title".into(), json!(t));
        }
        if let Some(l) = &change.location {
            o.insert("location".into(), json!(l.trim()));
        }
        if let Some(n) = &change.notes {
            o.insert("description".into(), json!(n.trim()));
        }
        if change.moves() {
            o.extend(span_fields(&s, &e, &local));
        }
        o.insert(
            "lastModifiedDate".into(),
            apple_date(local.1.to_datetime(Timestamp::now())),
        );
        // The event's own alarms and invitees go back as they came.
        let mine = |k: &str| {
            Value::Array(
                detail[k]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|a| a["pGuid"] == json!(guid))
                    .cloned()
                    .collect(),
            )
        };
        let body = json!({ "Event": ev, "Invitee": mine("Invitee"), "Alarm": mine("Alarm"), "ClientState": { "Collection": [{ "guid": pguid, "ctag": self.ctag(pguid)? }], "fullState": false } });
        let (from, to) = (
            local.1.to_datetime(s.instant().min(start.instant())).date(),
            local.1.to_datetime(e.instant().max(end.instant())).date(),
        );
        let mut params = self.common(&local.0, from, to);
        params.extend([("methodOverride", "PUT".to_string()), ("ifMatch", etag)]);
        self.post(&event_path("events", pguid, guid), &params, &body)
            .map(|_| id.to_string())
    }

    /// Deletes an event.
    pub fn delete(&self, id: &str) -> Result<()> {
        let (pguid, guid) = self.event_ref(id, "delete")?;
        let local = zone()?;
        let (ev, _, etag) = self.detail(pguid, guid, "delete")?;
        let (start, end) = event_span(&ev, &local.1)?;
        let body = json!({ "Event": {}, "Invitee": [], "Alarm": [], "ClientState": { "Collection": [{ "guid": pguid, "ctag": self.ctag(pguid)? }], "fullState": false } });
        let mut params = self.common(
            &local.0,
            local.1.to_datetime(start.instant()).date(),
            local.1.to_datetime(end.instant()).date(),
        );
        params.extend([("methodOverride", "DELETE".to_string()), ("ifMatch", etag)]);
        self.post(&event_path("events", pguid, guid), &params, &body)
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_empty_answer_is_no_events_and_a_strange_one_an_error() {
        use serde_json::json;
        assert_eq!(super::event_list(&json!({})).unwrap().len(), 0);
        assert_eq!(super::event_list(&json!({"Event": [{}]})).unwrap().len(), 1);
        assert!(super::event_list(&json!({"status": "maintenance"})).is_err());
        assert!(super::event_list(&json!(null)).is_err());
    }

    #[test]
    fn tz_values_resolve_like_the_c_library() {
        assert_eq!(tz_name("Europe/London").as_deref(), Some("Europe/London"));
        assert_eq!(tz_name(":Europe/London").as_deref(), Some("Europe/London"));
        assert_eq!(
            tz_name(":/usr/share/zoneinfo/Europe/London").as_deref(),
            Some("Europe/London")
        );
        // POSIX rules and nonsense have no IANA name: the system zone is used instead.
        assert_eq!(tz_name("EST5EDT,M3.2.0,M11.1.0"), None);
        assert_eq!(tz_name(""), None);
    }

    use super::*;
    use crate::time::utc;

    /// An event's guid is whatever its invitation said: it stays one segment of the path that reads it.
    #[test]
    fn an_events_guid_is_one_segment_of_its_path_whatever_it_holds() {
        assert_eq!(
            event_path(
                "eventdetail",
                "home",
                "1F2E3D4C-0000-4000-8000-000000000000__20261013T080000Z"
            ),
            "eventdetail/home/1F2E3D4C-0000-4000-8000-000000000000__20261013T080000Z"
        );
        assert_eq!(event_path("eventdetail", "home", "a?b"), "eventdetail/home/a%3Fb");
        assert_eq!(
            event_path("events", "ho me", "../../other#x@example.com"),
            "events/ho%20me/..%2F..%2Fother%23x%40example.com"
        );
        // An occurrence is refused a change before anything is asked of iCloud, and what is no ID is a mistake.
        let icloud = ICloud::default();
        assert!(matches!(
            icloud.event_ref("home/standup~20261013T080000Z", "change"),
            Err(Error::ReadOnly(_))
        ));
        assert!(matches!(icloud.event_ref("home/..", "change"), Err(Error::Usage(_))));
        assert_eq!(icloud.event_ref("home/a?b", "change").unwrap(), ("home", "a?b"));
    }

    #[test]
    fn a_rule_is_said_in_apples_words_or_else_as_an_icalendar_rule() {
        let rule = json!({"freq": "weekly", "interval": 2, "weekStart": "MO", "localizedRecurrenceRuleDisplayString": "Repeats every 2 weeks"});
        assert_eq!(rule_text(&rule).as_deref(), Some("Repeats every 2 weeks"));
        let rule = json!({"freq": "weekly", "interval": 2, "count": 10, "until": [20270101, 2027, 1, 1, 0, 0, 0]});
        assert_eq!(
            rule_text(&rule).as_deref(),
            Some("FREQ=WEEKLY;INTERVAL=2;COUNT=10;UNTIL=20270101")
        );
        assert_eq!(
            rule_text(&json!({"freq": "daily", "interval": 1})).as_deref(),
            Some("FREQ=DAILY")
        );
        assert_eq!(rule_text(&json!({"interval": 2})), None);
    }

    #[test]
    fn an_alarm_goes_off_so_many_minutes_before_or_after() {
        let alarm = |before: bool, days: i64, minutes: i64| {
            alarm_of(&json!({"messageType": "message", "measurement": {"before": before, "weeks": 0, "days": days, "hours": 1, "minutes": minutes, "seconds": 0}}))
                .map(|a| a.minutes_before)
        };
        assert_eq!(alarm(true, 0, 30), Some(90));
        assert_eq!(alarm(true, 1, 0), Some(1500));
        assert_eq!(alarm(false, 0, 0), Some(-60));
        assert_eq!(alarm_of(&json!({"guid": "a"})), None);
    }

    #[test]
    fn new_event_guids_are_random_v4() {
        let (a, b) = (upper_uuid(), upper_uuid());
        let parts: Vec<&str> = a.split('-').collect();
        assert_eq!(
            parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
            [8, 4, 4, 4, 12],
            "{a}"
        );
        assert!(
            a.chars()
                .all(|c| c == '-' || c.is_ascii_digit() || c.is_ascii_uppercase()),
            "{a}"
        );
        assert!(parts[2].starts_with('4') && "89AB".contains(&parts[3][..1]), "{a}");
        // The leading digits vary too, not only the clock-driven tail.
        assert_ne!(a[..13], b[..13]);
    }

    #[test]
    fn reads_apple_dates_in_the_event_zone() {
        let local = TimeZone::UTC;
        // 09:00 in London on 12 October (BST) is 08:00 UTC; the seventh field is ignored.
        let e = json!({"startDate": [20261012, 2026, 10, 12, 9, 0, 540], "endDate": [20261012, 2026, 10, 12, 9, 30, 870], "tz": "Europe/London"});
        let (s, x) = event_span(&e, &local).unwrap();
        assert_eq!(s, Time::At(utc(2026, 10, 12, 8, 0)));
        assert_eq!(x, Time::At(utc(2026, 10, 12, 8, 30)));
        // All-day: tz null, end exclusive.
        let d = |n| civil::date(2027, 7, n);
        let e = json!({"allDay": true, "tz": null, "startDate": [20270731, 2027, 7, 31, 0, 0, 0], "endDate": [20270801, 2027, 8, 1, 0, 0, 1440]});
        assert_eq!(
            event_span(&e, &local).unwrap(),
            (Time::Date(d(31)), Time::Date(civil::date(2027, 8, 1)))
        );
    }

    #[test]
    fn writes_spans_as_apple_does() {
        let local = ("Europe/Berlin".to_string(), TimeZone::get("Europe/Berlin").unwrap());
        let start = Time::At(utc(2026, 5, 30, 18, 0));
        let end = Time::At(utc(2026, 5, 30, 19, 0));
        let f = span_fields(&start, &end, &local);
        assert_eq!(f["startDate"], json!([20260530, 2026, 5, 30, 20, 0, 1200]));
        assert_eq!(f["endDate"], json!([20260530, 2026, 5, 30, 21, 0, 1260]));
        assert_eq!(
            (f["duration"].clone(), f["tz"].clone(), f["allDay"].clone()),
            (json!(60), json!("Europe/Berlin"), json!(false))
        );
        let d = |y, m, n| Time::Date(civil::date(y, m, n));
        let f = span_fields(&d(2027, 7, 31), &d(2027, 8, 9), &local);
        assert_eq!((f["duration"].clone(), f["tz"].clone()), (json!(12960), Value::Null));
        assert_eq!(f["endDate"], json!([20270809, 2027, 8, 9, 0, 0, 0]));
    }
}
