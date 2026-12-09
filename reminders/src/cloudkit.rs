//! iCloud Reminders over CloudKit web services: the private database of the
//! `com.apple.reminders` container, custom zone `Reminders`. Every call is a
//! POST of a JSON body to
//! `{ckdatabasews}/database/1/com.apple.reminders/production/private/<op>`.
//!
//! Lists other people shared with the account are in their owners' zones,
//! which CloudKit serves from the shared database (`…/production/shared`):
//! `changes/database` there lists them, and each is then read as the private
//! zone is, its `zoneID` naming the owner (`ownerRecordName`). The Notes
//! engine reads shared folders the same way (notes-sync,
//! `fetch_shared_zone_ids`), on answers measured there. This account's shared
//! database answered Reminders' `changes/database` in that shape (`{zones,
//! syncToken, moreComing}`, 2026-12-04) but held no list to read, so the
//! records in a shared zone are taken to be the private zone's `List` and
//! `Reminder`. A reminder in a shared zone is written as one in the private
//! zone is, by a `records/modify` to the shared database with that `zoneID`
//! (CloudKit's rule for a participant's write; not measured either, for the
//! same reason); a list there is its owner's to rename or delete.
//!
//! The request shapes are timlaing/pyicloud's Reminders service
//! (`services/reminders/{client,_reads,_writes}.py`), the only public
//! description of them; Reminders left CalDAV for this store in iOS 13.
//! All HTTP goes through [`SessionTransport`] (icloud-app's), over `icloud_session::Session`;
//! the tests point that at a fake server with icloud-session's mock mode.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

pub use icloud_app::SessionTransport;

pub const DB_PATH: &str = "/database/1/com.apple.reminders/production/private";
/// Where the zones other people shared with the account are.
pub const SHARED_DB_PATH: &str = "/database/1/com.apple.reminders/production/shared";
pub const ZONE: &str = "Reminders";
/// Records per changes/zone page (pyicloud asks for 200 too).
const PAGE_LIMIT: u64 = 200;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Anything icloud-session failed with: signed out, offline, an HTTP
    /// status, the daemon or the keyring out of reach, an answer that is not
    /// JSON. Kept whole, so the command line reports it as every iCloud
    /// tool does.
    #[error(transparent)]
    Session(#[from] icloud_session::Error),
    /// CloudKit answered 200 but refused a record or the zone.
    #[error("CloudKit {code}: {reason}")]
    CloudKit { code: String, reason: String },
    /// The reminder a write was for has been deleted on another device.
    #[error("\"{0}\" has been deleted")]
    Gone(String),
    /// A change the account may not make to what someone else shared with
    /// it: renaming or deleting their list, or any write when they shared it
    /// view-only (CloudKit's `ACCESS_DENIED`).
    #[error("\"{0}\" is someone else's, shared with you, and this is theirs to change")]
    ReadOnly(String),
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// A file of this computer's (the cache, the folder) that cannot be read or written.
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Other(e.to_string())
    }
}

impl Error {
    /// The iCloud web session is gone: the window shows its sign-in banner.
    pub fn is_sign_in(&self) -> bool {
        matches!(self, Error::Session(icloud_session::Error::SignInRequired))
    }

    /// CloudKit refused a write because the record changed on the server
    /// since its change tag was read.
    pub fn is_conflict(&self) -> bool {
        matches!(self, Error::CloudKit { code, .. } if code == "CONFLICT")
    }

    /// CloudKit has no such record: it was removed for good (Recently
    /// Deleted emptied) since it was last read.
    pub fn is_missing(&self) -> bool {
        matches!(self, Error::CloudKit { code, .. } if code == "NOT_FOUND")
    }
}

/// One record as CloudKit sends it, or a tombstone (`deleted`, no type).
#[derive(Debug, Clone, Default)]
pub struct Record {
    pub name: String,
    pub record_type: Option<String>,
    pub change_tag: Option<String>,
    /// A tombstone: the record is gone from the zone.
    pub deleted: bool,
    pub fields: Map<String, Value>,
    pub created_ms: Option<i64>,
    pub modified_ms: Option<i64>,
    /// A per-record refusal (`CONFLICT`, ...), with its reason.
    pub error: Option<(String, String)>,
    /// The record has a `share`: a CKShare of it, as a list shared with
    /// other people has (CloudKit Web Services' record dictionary names the
    /// share record there).
    pub shared: bool,
    /// Read from a zone someone else shared with the account: its owner
    /// ([`Zone::owner`]). Set by the [`CloudKit`] that read it.
    pub owner: Option<String>,
}

impl Record {
    pub fn from_value(v: &Value) -> Option<Record> {
        let error = v.get("serverErrorCode").and_then(Value::as_str).map(|code| {
            let reason = v.get("reason").and_then(Value::as_str).unwrap_or("");
            (code.to_owned(), reason.to_owned())
        });
        Some(Record {
            name: v.get("recordName")?.as_str()?.to_owned(),
            record_type: v.get("recordType").and_then(Value::as_str).map(str::to_owned),
            change_tag: v.get("recordChangeTag").and_then(Value::as_str).map(str::to_owned),
            deleted: v.get("deleted").and_then(Value::as_bool).unwrap_or(false),
            fields: v.get("fields").and_then(Value::as_object).cloned().unwrap_or_default(),
            created_ms: v.pointer("/created/timestamp").and_then(Value::as_i64),
            modified_ms: v.pointer("/modified/timestamp").and_then(Value::as_i64),
            error,
            shared: v.get("share").is_some_and(|s| !s.is_null()),
            owner: None,
        })
    }

    pub fn is_type(&self, t: &str) -> bool {
        self.record_type.as_deref() == Some(t)
    }

    /// A field's `value` (`None` when absent or null).
    pub fn value(&self, key: &str) -> Option<&Value> {
        self.fields
            .get(key)
            .and_then(|f| f.get("value"))
            .filter(|v| !v.is_null())
    }

    /// An INT64 or TIMESTAMP field.
    pub fn int(&self, key: &str) -> Option<i64> {
        self.value(key)?.as_i64()
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        self.value(key).and_then(Value::as_str)
    }

    /// A short text field: Apple sends some as STRING and some as the
    /// text's bytes in base64 (a hashtag's `Name`).
    pub fn text(&self, key: &str) -> Option<String> {
        use base64::Engine as _;
        let raw = self.str(key)?;
        let kind = self.fields.get(key).and_then(|f| f.get("type")).and_then(Value::as_str);
        let plain = kind.is_some_and(|k| k.ends_with("STRING"));
        if plain {
            return Some(raw.to_owned());
        }
        let bytes = base64::engine::general_purpose::STANDARD.decode(raw).ok()?;
        String::from_utf8(bytes).ok()
    }

    pub fn flag(&self, key: &str) -> bool {
        self.int(key).is_some_and(|v| v != 0)
    }

    /// The `recordName` a REFERENCE field points at.
    pub fn reference(&self, key: &str) -> Option<&str> {
        self.value(key)?.get("recordName")?.as_str()
    }

    pub fn strings(&self, key: &str) -> Vec<String> {
        match self.value(key) {
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            _ => Vec::new(),
        }
    }
}

/// One page of changes/zone.
#[derive(Debug)]
pub struct ZoneChanges {
    pub records: Vec<Record>,
    pub sync_token: String,
    pub more_coming: bool,
}

/// A zone of reminders: the account's own (`owner` none, in the private
/// database), or one someone else shared with it (in the shared database,
/// `owner` their `ownerRecordName`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zone {
    pub name: String,
    pub owner: Option<String>,
}

impl Zone {
    /// The account's own `Reminders` zone.
    pub fn private() -> Zone {
        Zone {
            name: ZONE.to_owned(),
            owner: None,
        }
    }

    /// The `zoneID` CloudKit takes: the owner named for a shared zone.
    pub fn id(&self) -> Value {
        match &self.owner {
            None => json!({ "zoneName": self.name, "zoneType": "REGULAR_CUSTOM_ZONE" }),
            Some(owner) => {
                json!({ "zoneName": self.name, "ownerRecordName": owner, "zoneType": "REGULAR_CUSTOM_ZONE" })
            }
        }
    }
}

pub struct CloudKit<'t> {
    t: &'t SessionTransport,
    base: String,
    zone: Zone,
    budget: Option<&'t Budget>,
}

/// What a run of requests may take in all: requests, records received and
/// time. Each request of a [`CloudKit`] given one ([`CloudKit::within`])
/// counts against it, and fails once it is spent; each answer is at most
/// icloud-session's 64 MiB, so it bounds the data too.
#[derive(Debug)]
pub struct Budget {
    /// Requests and records left.
    requests: AtomicUsize,
    records: AtomicUsize,
    deadline: Instant,
    /// What it started with, to say which ran out.
    limits: (usize, usize, Duration),
}

impl Budget {
    pub fn new(requests: usize, records: usize, time: Duration) -> Budget {
        Budget {
            requests: AtomicUsize::new(requests),
            records: AtomicUsize::new(records),
            deadline: Instant::now() + time,
            limits: (requests, records, time),
        }
    }

    /// One more request, if the budget has it.
    fn request(&self) -> Result<()> {
        let (requests, _, time) = self.limits;
        if Instant::now() >= self.deadline {
            return Err(Error::Other(format!("gave up after {} seconds", time.as_secs())));
        }
        take(&self.requests, 1).ok_or_else(|| Error::Other(format!("gave up after {requests} requests")))
    }

    /// `n` more records received, if the budget has them.
    fn received(&self, n: usize) -> Result<()> {
        let records = self.limits.1;
        take(&self.records, n).ok_or_else(|| Error::Other(format!("gave up past {records} records")))
    }
}

/// Takes `n` from what is `left`, if there is that much.
fn take(left: &AtomicUsize, n: usize) -> Option<()> {
    left.try_update(Ordering::SeqCst, Ordering::SeqCst, |l| l.checked_sub(n))
        .ok()
        .map(|_| ())
}

/// The account's own zone's `zoneID`.
pub fn zone_id() -> Value {
    Zone::private().id()
}

fn database_root(t: &SessionTransport) -> Result<String> {
    let root = t
        .service_url("ckdatabasews")?
        .ok_or_else(|| Error::Other("iCloud did not offer the ckdatabasews service for this account".into()))?;
    Ok(root.trim_end_matches('/').to_owned())
}

impl<'t> CloudKit<'t> {
    /// The account's own zone.
    pub fn connect(t: &'t SessionTransport) -> Result<Self> {
        Ok(Self {
            t,
            base: format!("{}{DB_PATH}", database_root(t)?),
            zone: Zone::private(),
            budget: None,
        })
    }

    /// A zone someone else shared with the account.
    pub fn connect_shared(t: &'t SessionTransport, zone: Zone) -> Result<Self> {
        Ok(Self {
            t,
            base: format!("{}{SHARED_DB_PATH}", database_root(t)?),
            zone,
            budget: None,
        })
    }

    /// This zone, its requests counted against `budget`.
    pub fn within(self, budget: &'t Budget) -> Self {
        Self {
            budget: Some(budget),
            ..self
        }
    }

    /// The zones other people shared with the account: the shared database's
    /// `changes/database` from the start, page by page. A zone marked
    /// `deleted` or `purged` (no longer shared) is left out, and one listed
    /// twice is one. A page that says more is coming without a new token is
    /// an error, never asked for again (as notes-sync does). Every page
    /// counts against `budget`.
    pub fn shared_zones(t: &SessionTransport, budget: &Budget) -> Result<Vec<Zone>> {
        let url = format!(
            "{}{SHARED_DB_PATH}/changes/database?remapEnums=true&getCurrentSyncToken=true",
            database_root(t)?
        );
        let mut zones: Vec<Zone> = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let body = match &token {
                Some(t) => json!({ "syncToken": t }),
                None => json!({}),
            };
            budget.request()?;
            let v = t.post_json(&url, &body)?;
            server_error(&v)?;
            let listed = v
                .get("zones")
                .and_then(Value::as_array)
                .ok_or_else(|| Error::Other("the shared database's changes/database returned no zones".into()))?;
            budget.received(listed.len())?;
            for z in listed {
                let id = z.get("zoneID");
                let Some(name) = id.and_then(|id| id.get("zoneName")).and_then(Value::as_str) else {
                    return Err(Error::Other("the shared database listed a zone with no name".into()));
                };
                let zone = Zone {
                    name: name.to_owned(),
                    owner: id
                        .and_then(|id| id.get("ownerRecordName"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                };
                let gone = [z.get("deleted"), z.get("purged")]
                    .into_iter()
                    .any(|f| f.and_then(Value::as_bool) == Some(true));
                zones.retain(|known| *known != zone);
                // A shared zone always has an owner; one without is not read.
                if !gone && zone.owner.is_some() {
                    zones.push(zone);
                }
            }
            let next = v.get("syncToken").and_then(Value::as_str).map(str::to_owned);
            if v.get("moreComing").and_then(Value::as_bool) != Some(true) {
                return Ok(zones);
            }
            if next.is_none() || next == token {
                return Err(Error::Other(
                    "the shared database said more zones are coming without a new syncToken".into(),
                ));
            }
            token = next;
        }
    }

    /// The session appends its client params (clientBuildNumber, dsid, ...).
    fn post(&self, op: &str, body: &Value) -> Result<Value> {
        let url = format!("{}/{op}?remapEnums=true&getCurrentSyncToken=true", self.base);
        self.spend()?;
        let v = self.t.post_json(&url, body)?;
        server_error(&v)?;
        Ok(v)
    }

    /// The JSON an asset field's `downloadURL` serves (a list's sections).
    pub fn asset_json(&self, url: &str) -> Result<Value> {
        // CloudKit leaves the file's name to the client.
        self.spend()?;
        Ok(self.t.get_json(&url.replace("${f}", "asset.json"))?)
    }

    /// One more request, if this zone has a budget and it has one left.
    fn spend(&self) -> Result<()> {
        self.budget.map_or(Ok(()), Budget::request)
    }

    /// One page of changes/zone for `types`, from `token` (`None`: the whole
    /// zone). A zone-level error (an expired token) is returned, so the
    /// caller can start over without one.
    pub fn zone_changes(&self, types: &[&str], token: Option<&str>) -> Result<ZoneChanges> {
        let mut zone = json!({ "zoneID": self.zone.id(), "desiredRecordTypes": types, "reverse": false });
        if let Some(t) = token {
            zone["syncToken"] = json!(t);
        }
        let v = self.post("changes/zone", &json!({ "zones": [zone], "resultsLimit": PAGE_LIMIT }))?;
        let z = v
            .get("zones")
            .and_then(Value::as_array)
            .and_then(|zs| zs.first())
            .ok_or_else(|| Error::Other("changes/zone returned no zone".into()))?;
        server_error(z)?;
        let records = records_of(z);
        if let Some(budget) = self.budget {
            budget.received(records.len())?;
        }
        Ok(ZoneChanges {
            records: self.owned(records),
            sync_token: z
                .get("syncToken")
                .and_then(Value::as_str)
                .ok_or_else(|| Error::Other("changes/zone returned no syncToken".into()))?
                .to_owned(),
            more_coming: z.get("moreComing").and_then(Value::as_bool).unwrap_or(false),
        })
    }

    /// Every record of `types` changed since `token` (all of them without
    /// one), page by page, and the token to ask from next time. A page that
    /// says more is coming without a new token is an error, never asked for
    /// again.
    pub fn all_changes(&self, types: &[&str], token: Option<&str>) -> Result<(Vec<Record>, String)> {
        let mut page = self.zone_changes(types, token)?;
        let mut records = std::mem::take(&mut page.records);
        while page.more_coming {
            let next = self.zone_changes(types, Some(&page.sync_token))?;
            if next.more_coming && next.sync_token == page.sync_token {
                return Err(Error::Other(
                    "changes/zone said more is coming without a new syncToken".into(),
                ));
            }
            page = next;
            records.append(&mut page.records);
        }
        Ok((records, page.sync_token))
    }

    /// Records by name (missing ones come back with an error code).
    pub fn lookup(&self, names: &[&str]) -> Result<Vec<Record>> {
        let records: Vec<Value> = names.iter().map(|n| json!({ "recordName": n })).collect();
        let v = self.post(
            "records/lookup",
            &json!({ "records": records, "zoneID": self.zone.id() }),
        )?;
        Ok(self.owned(records_of(&v)))
    }

    /// The records this client read, marked with its zone's owner.
    fn owned(&self, mut records: Vec<Record>) -> Vec<Record> {
        for r in &mut records {
            r.owner.clone_from(&self.zone.owner);
        }
        records
    }

    /// One records/modify of `operations`, atomic. Returns the records
    /// CloudKit answered with; a per-record refusal is the error.
    pub fn modify(&self, operations: Vec<Value>) -> Result<Vec<Record>> {
        let body = json!({ "operations": operations, "zoneID": self.zone.id(), "atomic": true });
        let records = self.owned(records_of(&self.post("records/modify", &body)?));
        if let Some((code, reason)) = records.iter().find_map(|r| r.error.clone()) {
            return Err(Error::CloudKit { code, reason });
        }
        Ok(records)
    }
}

fn server_error(v: &Value) -> Result<()> {
    match v.get("serverErrorCode").and_then(Value::as_str) {
        Some(code) => Err(Error::CloudKit {
            code: code.to_owned(),
            reason: v.get("reason").and_then(Value::as_str).unwrap_or("").to_owned(),
        }),
        None => Ok(()),
    }
}

fn records_of(v: &Value) -> Vec<Record> {
    v.get("records")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Record::from_value).collect())
        .unwrap_or_default()
}
