//! Sync and writes: what the window, the command line and the background
//! timer all do, through one [`SessionTransport`] and one [`Store`].
//!
//! A sync takes every `List` (a full changes/zone for that type: lists are
//! few, and their changes do not show in the reminders' delta stream, per
//! Psavvas/iCloud-Reminders-for-Windows), then the `Reminder` records
//! changed since the stored sync token (all of them without one, or when
//! CloudKit answers `CHANGE_TOKEN_EXPIRED`). Writes go straight to iCloud;
//! the cache is updated from the records records/modify answers with
//! (CloudKit Web Services returns the saved records). There is no offline
//! queue: a change made without a network fails and says so.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::cloudkit::{self, CloudKit, Error, Record, Result, SessionTransport, Zone};
use crate::due::Due;
use crate::model::{self, Change, List, Parsed, Reminder};
use crate::store::{Cache, SharedZone, Store};

/// A background run syncs when the last sync is older than this.
pub const SYNC_EVERY: Duration = Duration::from_secs(4 * 60);

pub struct Service<'a> {
    t: &'a SessionTransport,
    pub store: Store,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    /// Every list, the account's own and those shared with it.
    pub lists: usize,
    /// Of [`SyncReport::lists`], those someone else shared with the account.
    pub shared_lists: usize,
    pub reminders: usize,
    /// Reminder records that came in (changed or gone).
    pub changed: usize,
    /// The token was refused (or missing) and every reminder was fetched.
    pub full: bool,
    /// Records this version could not read, each `<recordName>: <why>`.
    /// The sync went on without them; see [`Service::sync`].
    pub skipped: Vec<String>,
    /// Why lists others shared with the account could not be read (they
    /// keep what was cached); the account's own synced.
    pub shared_error: Option<String>,
}

impl SyncReport {
    /// The skipped records, and lists shared with the account that could not
    /// be read, as one line, for stderr, a toast or `warning`.
    pub fn warning(&self) -> Option<String> {
        // A few to look up, not one per record: a format change can skip
        // them all.
        const SHOWN: usize = 3;
        let skipped = (!self.skipped.is_empty()).then(|| {
            let more = match self.skipped.len().saturating_sub(SHOWN) {
                0 => String::new(),
                n => format!("; and {n} more"),
            };
            let shown = &self.skipped[..self.skipped.len().min(SHOWN)];
            format!(
                "skipped {} unreadable record(s): {}{more}",
                self.skipped.len(),
                shown.join("; ")
            )
        });
        let shared = self
            .shared_error
            .as_ref()
            .map(|e| format!("lists shared with you were not synced and show as last synced: {e}"));
        match (skipped, shared) {
            (Some(a), Some(b)) => Some(format!("{a}; {b}")),
            (a, b) => a.or(b),
        }
    }
}

pub use icloud_session::time::now_ms;

impl<'a> Service<'a> {
    pub fn new(t: &'a SessionTransport, store: Store) -> Self {
        Service { t, store }
    }

    /// The cache as last saved (files are replaced whole, so a read needs
    /// no lock).
    pub fn cache(&self) -> Result<Cache> {
        Ok(self.store.cache()?)
    }

    /// Fetches what changed and saves it. `full` ignores the sync token.
    ///
    /// A record whose fields do not read (the errors of
    /// [`Reminder::from_record`] and [`List::from_record`]: a title document
    /// that does not decode, an unknown time zone) is skipped and named in
    /// [`SyncReport::skipped`]; any other failure fails the sync. A skipped
    /// record is never taken as gone: its cached copy, if any, stays as it
    /// was. The sync token is then not advanced, so the next sync fetches it
    /// again (and says so again) instead of losing it until it next changes.
    ///
    /// The account's own zone comes first; then each zone someone else shared
    /// with it ([`CloudKit::shared_zones`]), read the same way with a token of
    /// its own. A zone no longer listed, or gone when read (`ZONE_NOT_FOUND`:
    /// unshared meanwhile), takes its lists and reminders from the cache. One
    /// that fails otherwise, or all of them when the listing does, keeps what
    /// was cached and is named in [`SyncReport::shared_error`]: the account's
    /// own reminders still sync. Signed out fails the sync, as ever.
    pub fn sync(&self, full: bool) -> Result<SyncReport> {
        // The signed-in account's dsid: a cache of another account's data
        // is never shown.
        let account = self.t.with(|s| Ok(s.dsid().to_owned()))?;
        let start = self.cache()?;
        let same = start.account == account;
        let before = if same { snapshot(&start) } else { Snapshot::new() };
        let own_token = start.sync_token.clone().filter(|_| same && !full);
        let own = fetch_zone(&CloudKit::connect(self.t)?, own_token.as_deref())?;

        // Others' zones: `None` when they could not be listed.
        let mut shared_errors = Vec::new();
        let listed = match CloudKit::shared_zones(self.t) {
            Ok(zones) => Some(zones),
            Err(e) if e.is_sign_in() => return Err(e),
            Err(e) => {
                shared_errors.push(e.to_string());
                None
            }
        };
        let mut fetched_shared: Vec<(String, String, Fetched)> = Vec::new();
        let mut failed: BTreeSet<String> = BTreeSet::new();
        for zone in listed.iter().flatten() {
            let owner = zone.owner.clone().expect("shared_zones lists only zones with an owner");
            let token = start
                .shared_zones
                .get(&owner)
                .and_then(|z| z.sync_token.clone())
                .filter(|_| same && !full);
            match fetch_zone(&CloudKit::connect_shared(self.t, zone.clone())?, token.as_deref()) {
                Ok(f) => fetched_shared.push((owner, zone.name.clone(), f)),
                // Unshared since it was listed: gone, as an unlisted one is.
                Err(Error::CloudKit { code, .. }) if code == "ZONE_NOT_FOUND" => {}
                Err(e) if e.is_sign_in() => return Err(e),
                Err(e) => {
                    shared_errors.push(e.to_string());
                    failed.insert(owner);
                }
            }
        }

        let _lock = self.store.lock()?;
        // Re-read under the lock: a write may have landed meanwhile.
        let mut cache = self.cache()?;
        if cache.account != account {
            cache.reminders.clear();
            cache.lists.clear();
            cache.shared_zones.clear();
        }
        cache.account = account;
        let mut reminders = std::mem::take(&mut cache.reminders);
        let mut cached_lists = std::mem::take(&mut cache.lists);
        // The cached reminders and lists of one zone, taken out.
        let mut zone_of = |owner: Option<&str>| {
            let (zone, rest): (BTreeMap<_, _>, BTreeMap<_, _>) = std::mem::take(&mut reminders)
                .into_iter()
                .partition(|(_, r)| r.owner.as_deref() == owner);
            reminders = rest;
            let (lists, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut cached_lists)
                .into_iter()
                .partition(|l| l.owner.as_deref() == owner);
            cached_lists = rest;
            (zone, lists)
        };
        let mut out = BTreeMap::new();
        let mut lists = Vec::new();
        let mut fold = |f: Fetched, (current, cached): (BTreeMap<String, Reminder>, Vec<List>)| {
            out.append(&mut merge(&before, current, f.reminders, f.full, &f.skipped_ids));
            // Lists come whole each time: a skipped one keeps its cached copy.
            lists.extend(f.lists);
            lists.extend(cached.into_iter().filter(|l| f.skipped_ids.contains(&l.id)));
        };
        let changed = own.changed + fetched_shared.iter().map(|(_, _, f)| f.changed).sum::<usize>();
        let full = own.full;
        let mut skipped = own.skipped.clone();
        cache.sync_token = own.token.clone();
        fold(own, zone_of(None));
        let mut shared_zones = BTreeMap::new();
        for (owner, name, f) in fetched_shared {
            skipped.extend(f.skipped.iter().cloned());
            shared_zones.insert(
                owner.clone(),
                SharedZone {
                    name,
                    sync_token: f.token.clone(),
                },
            );
            fold(f, zone_of(Some(&owner)));
        }
        // A zone that could not be read keeps what was cached of it.
        let kept: Vec<String> = match &listed {
            None => cache.shared_zones.keys().cloned().collect(),
            Some(_) => failed.into_iter().collect(),
        };
        for owner in kept {
            let (rs, ls) = zone_of(Some(&owner));
            out.extend(rs);
            lists.extend(ls);
            if let Some(z) = cache.shared_zones.get(&owner) {
                shared_zones.insert(owner, z.clone());
            }
        }
        // What is left belongs to zones no longer shared: it goes.
        lists.sort_by_key(|l| l.name.to_lowercase());
        cache.reminders = out;
        cache.lists = lists;
        cache.shared_zones = shared_zones;
        cache.synced_ms = Some(now_ms());
        self.store.save_cache(&cache)?;
        Ok(SyncReport {
            lists: cache.lists.len(),
            shared_lists: cache.lists.iter().filter(|l| l.owner.is_some()).count(),
            reminders: cache.reminders.len(),
            changed,
            full,
            skipped,
            shared_error: (!shared_errors.is_empty()).then(|| shared_errors.join("; ")),
        })
    }

    /// Folds what CloudKit answered about one reminder into the cache: the
    /// server's copy as saved, or that it is gone.
    fn store_one(&self, id: &str, live: Option<&Reminder>) -> Result<()> {
        let _lock = self.store.lock()?;
        let mut cache = self.cache()?;
        match live {
            Some(r) => cache.reminders.insert(id.to_owned(), r.clone()),
            None => cache.reminders.remove(id),
        };
        Ok(self.store.save_cache(&cache)?)
    }

    /// The CloudKit for the zone `owner`'s records are in: the account's
    /// own (`None`), or the one that owner shared with it.
    fn zone_of(&self, owner: Option<&str>) -> Result<CloudKit<'a>> {
        let Some(owner) = owner else {
            return CloudKit::connect(self.t);
        };
        let name = self
            .cache()?
            .shared_zones
            .get(owner)
            .map_or_else(|| cloudkit::ZONE.to_owned(), |z| z.name.clone());
        CloudKit::connect_shared(
            self.t,
            Zone {
                name,
                owner: Some(owner.to_owned()),
            },
        )
    }

    /// A fresh copy of one reminder from iCloud; `None` when it is gone.
    fn fetch(&self, id: &str, owner: Option<&str>) -> Result<Option<Reminder>> {
        let ck = self.zone_of(owner)?;
        let live = saved_reminder(id, &ck.lookup(&[id])?)?;
        self.store_one(id, live.as_ref())?;
        Ok(live)
    }

    /// Whether iCloud has ever had the reminder `id`: `None` when it has
    /// not (`NOT_FOUND`), `Some(None)` when it is deleted, else the
    /// reminder, now in the cache too.
    /// `owner` names the zone it is in, as [`List::owner`] does.
    pub fn look_up(&self, id: &str, owner: Option<&str>) -> Result<Option<Option<Reminder>>> {
        let ck = self.zone_of(owner)?;
        let records = ck.lookup(&[id])?;
        if records
            .iter()
            .any(|r| r.name == id && r.error.as_ref().is_some_and(|(code, _)| code == "NOT_FOUND"))
        {
            return Ok(None);
        }
        let live = saved_reminder(id, &records)?;
        self.store_one(id, live.as_ref())?;
        Ok(Some(live))
    }

    /// Folds a successful write's answer into the cache. The write
    /// happened, so a failure here is a warning, not an error: reporting
    /// it as failed would invite writing it again.
    fn cache_written(&self, id: &str, live: Option<&Reminder>) -> Option<String> {
        self.store_one(id, live)
            .err()
            .map(|e| format!("saved in iCloud; local cache not updated: {e}"))
    }

    /// Adds a reminder to `list_id`.
    pub fn add(&self, list_id: &str, title: &str, notes: &str, due: Option<&Due>) -> Result<Saved<Reminder>> {
        self.add_as(&new_uuid(), list_id, title, notes, due)
    }

    /// [`Service::add`] as `Reminder/<uuid>`: a caller that records the
    /// UUID before sending can tell later whether the add reached iCloud.
    pub fn add_as(
        &self,
        uuid: &str,
        list_id: &str,
        title: &str,
        notes: &str,
        due: Option<&Due>,
    ) -> Result<Saved<Reminder>> {
        let list = self.cache()?.list(list_id).cloned();
        let owner = list.as_ref().and_then(|l| l.owner.clone());
        let replica = self.store.replica()?;
        let ck = self.zone_of(owner.as_deref())?;
        let op = model::create_op(uuid, list_id, title, notes, due, &replica, now_ms());
        let name = list.map_or_else(|| title.to_owned(), |l| l.name);
        let records = ck.modify(vec![op]).map_err(|e| view_only(e, owner.as_deref(), &name))?;
        let id = format!("Reminder/{uuid}");
        let live = saved_reminder(&id, &records)?
            .ok_or_else(|| Error::Other(format!("CloudKit answered the new {id} as deleted")))?;
        Ok(Saved {
            warning: self.cache_written(&id, Some(&live)),
            value: live,
        })
    }

    /// Writes `changes` to the reminder `r` (as cached). When it changed on
    /// another device since (CloudKit's CONFLICT), the change is written
    /// once more over the fresh copy: these are field-level intents (this
    /// title, completed), so they win over what they did not touch; those
    /// the fresh copy already has are dropped, and when none is left
    /// nothing is written. One removed for good meanwhile (`NOT_FOUND`) is
    /// looked up the same way, and found gone. Returns the reminder as
    /// saved; `None` after a delete.
    pub fn update(&self, r: &Reminder, changes: &[Change]) -> Result<Saved<Option<Reminder>>> {
        let owner = r.owner.as_deref();
        let replica = self.store.replica()?;
        let ck = self.zone_of(owner)?;
        let write = |r: &Reminder, changes: &[Change]| {
            let op = model::update_op(r, changes, &replica, now_ms()).map_err(Error::Other)?;
            ck.modify(vec![op]).map_err(|e| view_only(e, owner, &r.title))
        };
        let records = match write(r, changes) {
            Err(e) if e.is_conflict() || e.is_missing() => {
                let Some(fresh) = self.fetch(&r.id, owner)? else {
                    return if changes.contains(&Change::Deleted) {
                        Ok(Saved {
                            value: None,
                            warning: None,
                        })
                    } else {
                        Err(Error::Gone(r.title.clone()))
                    };
                };
                let left: Vec<Change> = changes.iter().filter(|c| !has(&fresh, c)).cloned().collect();
                if left.is_empty() {
                    return Ok(Saved {
                        value: Some(fresh),
                        warning: None,
                    });
                }
                write(&fresh, &left)?
            }
            other => other?,
        };
        let live = saved_reminder(&r.id, &records)?;
        Ok(Saved {
            warning: self.cache_written(&r.id, live.as_ref()),
            value: live,
        })
    }

    /// Folds what CloudKit answered about one list into the cache, as
    /// [`Service::cache_written`] does a reminder's.
    fn list_written(&self, id: &str, live: Option<&List>) -> Option<String> {
        let store = || -> Result<()> {
            let _lock = self.store.lock()?;
            let mut cache = self.cache()?;
            cache.lists.retain(|l| l.id != id);
            cache.lists.extend(live.cloned());
            cache.lists.sort_by_key(|l| l.name.to_lowercase());
            Ok(self.store.save_cache(&cache)?)
        };
        store()
            .err()
            .map(|e| format!("saved in iCloud; local cache not updated: {e}"))
    }

    /// Makes the list `List/<uuid>` named `name` (see
    /// [`model::list_create_op`]). A caller that records the UUID before
    /// sending can tell later whether it was made ([`Service::look_up_list`]).
    pub fn create_list(&self, uuid: &str, name: &str) -> Result<Saved<List>> {
        let replica = self.store.replica()?;
        let ck = CloudKit::connect(self.t)?;
        let records = ck.modify(vec![model::list_create_op(uuid, name, &replica, now_ms())])?;
        let id = format!("List/{uuid}");
        let live = saved_list(&id, &records)?
            .ok_or_else(|| Error::Other(format!("CloudKit answered the new {id} as deleted")))?;
        Ok(Saved {
            warning: self.list_written(&id, Some(&live)),
            value: live,
        })
    }

    /// Whether iCloud has ever had the list `id`, as [`Service::look_up`].
    pub fn look_up_list(&self, id: &str) -> Result<Option<Option<List>>> {
        let ck = CloudKit::connect(self.t)?;
        let records = ck.lookup(&[id])?;
        if records
            .iter()
            .any(|r| r.name == id && r.error.as_ref().is_some_and(|(code, _)| code == "NOT_FOUND"))
        {
            return Ok(None);
        }
        let live = saved_list(id, &records)?;
        if let Some(w) = self.list_written(id, live.as_ref()) {
            return Err(Error::Other(w));
        }
        Ok(Some(live))
    }

    /// Writes `change` to the list `l` (as cached); on CloudKit's CONFLICT
    /// (changed elsewhere since) once more over a fresh copy, unless that
    /// already has it. Returns the list as saved; `None` once deleted. A
    /// rename of a list deleted meanwhile is [`Error::Gone`].
    pub fn update_list(&self, l: &List, change: &model::ListChange) -> Result<Saved<Option<List>>> {
        if l.owner.is_some() {
            return Err(Error::ReadOnly(l.name.clone()));
        }
        let replica = self.store.replica()?;
        let ck = CloudKit::connect(self.t)?;
        let write = |l: &List| {
            let op = model::list_update_op(l, change, &replica, now_ms()).map_err(Error::Other)?;
            ck.modify(vec![op])
        };
        let records = match write(l) {
            Err(e) if e.is_conflict() || e.is_missing() => {
                let fresh = saved_list(&l.id, &ck.lookup(&[&l.id])?)?;
                if change.done(fresh.as_ref()) {
                    return Ok(Saved {
                        warning: self.list_written(&l.id, fresh.as_ref()),
                        value: fresh,
                    });
                }
                match fresh {
                    Some(fresh) => write(&fresh)?,
                    None => return Err(Error::Gone(l.name.clone())),
                }
            }
            other => other?,
        };
        let live = saved_list(&l.id, &records)?;
        Ok(Saved {
            warning: self.list_written(&l.id, live.as_ref()),
            value: live,
        })
    }
}

/// A write to a zone someone shared with the account that CloudKit refused
/// with `ACCESS_DENIED`: they shared it view-only. [`Error::ReadOnly`]
/// names `what`; any other error is returned as it is.
fn view_only(e: Error, owner: Option<&str>, what: &str) -> Error {
    match e {
        Error::CloudKit { code, .. } if owner.is_some() && code == "ACCESS_DENIED" => Error::ReadOnly(what.to_owned()),
        e => e,
    }
}

/// What one zone's fetch brought.
struct Fetched {
    /// Every live list of the zone (lists come whole each time).
    lists: Vec<List>,
    /// The Reminder records changed since the token, read.
    reminders: Vec<Parsed>,
    /// Reminder records that came in (changed or gone).
    changed: usize,
    /// The token to ask from next time: the one asked from again when a
    /// record was skipped.
    token: Option<String>,
    /// Every reminder was fetched (no token, or it was refused).
    full: bool,
    skipped: Vec<String>,
    skipped_ids: BTreeSet<String>,
}

/// Every `List` of `ck`'s zone, and its `Reminder` records changed since
/// `token` (all of them without one, or when it is refused).
fn fetch_zone(ck: &CloudKit, token: Option<&str>) -> Result<Fetched> {
    let (list_records, _) = ck.all_changes(&["List"], None)?;
    let mut lists = Vec::new();
    let mut skipped = Vec::new();
    let mut skipped_ids = BTreeSet::new();
    for r in &list_records {
        match List::from_record(r) {
            Ok(l) => lists.extend(l),
            Err(e) => {
                skipped.push(e);
                skipped_ids.insert(r.name.clone());
            }
        }
    }
    // CloudKit refuses a stale token with CHANGE_TOKEN_EXPIRED, or at zone
    // level with BAD_REQUEST ("Unknown sync continuation type"); the Notes
    // engine recovers from the latter the same way
    // (notes-sync/src/cloudkit/client.rs, fetch_zone_changes).
    let delta = match token {
        Some(t) => match ck.all_changes(&["Reminder"], Some(t)) {
            Ok(delta) => Some(delta),
            Err(Error::CloudKit { code, .. }) if code == "CHANGE_TOKEN_EXPIRED" || code == "BAD_REQUEST" => None,
            Err(e) => return Err(e),
        },
        None => None,
    };
    let (records, new_token, full) = match delta {
        Some((records, token)) => (records, token, false),
        None => {
            let (records, token) = ck.all_changes(&["Reminder"], None)?;
            (records, token, true)
        }
    };
    let mut reminders = Vec::new();
    for r in &records {
        match Reminder::from_record(r) {
            Ok(p) => reminders.push(p),
            Err(e) => {
                skipped.push(e);
                skipped_ids.insert(r.name.clone());
            }
        }
    }
    Ok(Fetched {
        lists,
        reminders,
        changed: records.len(),
        // With a record skipped, the next sync asks from the same token.
        token: if skipped.is_empty() {
            Some(new_token)
        } else {
            token.map(str::to_owned)
        },
        full,
        skipped,
        skipped_ids,
    })
}

/// The list `id` among the records CloudKit answered with, as
/// [`saved_reminder`]: `None` when deleted or no longer there.
fn saved_list(id: &str, records: &[Record]) -> Result<Option<List>> {
    let rec = records
        .iter()
        .find(|r| r.name == id)
        .ok_or_else(|| Error::Other(format!("CloudKit's answer has no record {id}")))?;
    if let Some((code, reason)) = &rec.error {
        if code == "NOT_FOUND" {
            return Ok(None);
        }
        return Err(Error::CloudKit {
            code: code.clone(),
            reason: reason.clone(),
        });
    }
    if !rec.deleted && !rec.is_type("List") {
        return Err(Error::Other(format!("{id} is not a list")));
    }
    List::from_record(rec).map_err(Error::Other)
}

/// `ICLOUD_REMINDERS_UUID_ORDER=up|down` (debug builds only) makes each new
/// UUID sort after (`up`) or before (`down`) every one made earlier, also by
/// another process: `tests/folder_model.rs` runs each case both ways, so an
/// outcome that hangs on which of two reminders has the lower ID shows. A
/// release build has no hook.
pub const UUID_ORDER: &str = "ICLOUD_REMINDERS_UUID_ORDER";

/// A new reminder's UUID, as Apple's are written.
pub fn new_uuid() -> String {
    let id = uuid::Uuid::new_v4();
    #[cfg(debug_assertions)]
    if let Some(order) = std::env::var_os(UUID_ORDER) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static LAST: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        // Strictly later than the last one this process made.
        let next = |last: u64| nanos.max(last + 1);
        let at = next(
            LAST.try_update(Ordering::SeqCst, Ordering::SeqCst, |l| Some(next(l)))
                .unwrap_or(0),
        );
        let key = if order == "down" { u64::MAX - at } else { at };
        let rest = id.as_u128() as u64;
        return uuid::Uuid::from_u64_pair(key, rest).to_string().to_uppercase();
    }
    id.to_string().to_uppercase()
}

/// What a write saved, and why the local cache may not show it.
#[derive(Debug)]
pub struct Saved<T> {
    pub value: T,
    pub warning: Option<String>,
}

/// Whether `r` already is as `change` would make it.
fn has(r: &Reminder, change: &Change) -> bool {
    match change {
        Change::Title(t) => r.title == *t,
        Change::Notes(n) => r.notes == *n,
        Change::Completed(c) => r.completed == *c,
        Change::Due(d) => r.due == *d,
        Change::Deleted => false,
    }
}

/// The reminder `id` among the records CloudKit answered with: `Some` when
/// live, `None` when deleted or no longer there (`NOT_FOUND`). Missing from
/// the answer is an error.
fn saved_reminder(id: &str, records: &[Record]) -> Result<Option<Reminder>> {
    let rec = records
        .iter()
        .find(|r| r.name == id)
        .ok_or_else(|| Error::Other(format!("CloudKit's answer has no record {id}")))?;
    if let Some((code, reason)) = &rec.error {
        if code == "NOT_FOUND" {
            return Ok(None);
        }
        return Err(Error::CloudKit {
            code: code.clone(),
            reason: reason.clone(),
        });
    }
    match Reminder::from_record(rec).map_err(Error::Other)? {
        Parsed::Live(r) => Ok(Some(*r)),
        Parsed::Gone(_) => Ok(None),
        Parsed::NotAReminder => Err(Error::Other(format!("{id} is not a reminder"))),
    }
}

/// Each cached reminder's change tag when a sync began. A write that lands
/// while the sync fetches changes it: a new tag, a new id, or a gone one.
type Snapshot = BTreeMap<String, Option<String>>;

fn snapshot(cache: &Cache) -> Snapshot {
    cache
        .reminders
        .iter()
        .map(|(id, r)| (id.clone(), r.change_tag.clone()))
        .collect()
}

/// A sync's fetched reminders merged into the cache as it is now (`current`,
/// read under the lock). A reminder a write touched during the fetch keeps
/// its cached state, present or deleted, unless the fetched copy was
/// modified later; everything else takes the fetched state. A `full` fetch
/// is the whole set, so untouched reminders it lacks are gone, but not the
/// `skipped` ones: it has those, unread, and they keep their cached copy.
fn merge(
    before: &Snapshot,
    current: BTreeMap<String, Reminder>,
    fetched: Vec<Parsed>,
    full: bool,
    skipped: &BTreeSet<String>,
) -> BTreeMap<String, Reminder> {
    let touched = |id: &str| before.get(id) != current.get(id).map(|r| &r.change_tag);
    let keep = |id: &str| touched(id) || skipped.contains(id);
    let mut out: BTreeMap<String, Reminder> = if full {
        current
            .iter()
            .filter(|(id, _)| keep(id))
            .map(|(id, r)| (id.clone(), r.clone()))
            .collect()
    } else {
        current.clone()
    };
    for p in fetched {
        match p {
            Parsed::Live(rem) => {
                if touched(&rem.id) {
                    let later = |c: &Reminder| matches!((rem.modified_ms, c.modified_ms), (Some(a), Some(b)) if a > b);
                    if !current.get(&rem.id).is_some_and(later) {
                        continue;
                    }
                }
                out.insert(rem.id.clone(), *rem);
            }
            Parsed::Gone(id) => {
                out.remove(&id);
            }
            Parsed::NotAReminder => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rem(id: &str, tag: &str, modified_ms: i64) -> Reminder {
        Reminder {
            id: id.into(),
            list_id: "List/A".into(),
            title: id.into(),
            notes: String::new(),
            completed: false,
            completed_ms: None,
            due: None,
            priority: 0,
            flagged: false,
            parent_id: None,
            alarms: 0,
            created_ms: None,
            modified_ms: Some(modified_ms),
            change_tag: Some(tag.into()),
            tokens: None,
            owner: None,
        }
    }

    fn map(rs: Vec<Reminder>) -> BTreeMap<String, Reminder> {
        rs.into_iter().map(|r| (r.id.clone(), r)).collect()
    }

    fn live(r: &Reminder) -> Parsed {
        Parsed::Live(Box::new(r.clone()))
    }

    /// A list someone shared with the account is its owner's to rename or
    /// delete: refused as `ReadOnly` before anything is sent (the transport
    /// here is never connected). Nor is it the list an unnamed add goes to.
    #[test]
    fn a_list_someone_shared_is_not_renamed_or_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let theirs = List {
            id: "List/FAMILY".into(),
            name: "Family".into(),
            owner: Some("_OWNER".into()),
            ..List::default()
        };
        store
            .save_cache(&Cache {
                lists: vec![theirs.clone()],
                ..Cache::default()
            })
            .unwrap();
        let t = SessionTransport::default();
        let svc = Service::new(&t, store);
        let read_only = |e: Error| matches!(e, Error::ReadOnly(_));
        let rename = model::ListChange::Name("Kin".into());
        assert!(read_only(svc.update_list(&theirs, &rename).unwrap_err()));
        assert!(read_only(
            svc.update_list(&theirs, &model::ListChange::Deleted).unwrap_err()
        ));
        assert!(svc.cache().unwrap().only_list().is_none());
    }

    #[test]
    fn a_delete_during_the_fetch_stays_deleted() {
        let a = rem("Reminder/a", "t1", 10);
        let before = snapshot(&Cache {
            reminders: map(vec![a.clone()]),
            ..Cache::default()
        });
        for full in [false, true] {
            let out = merge(&before, BTreeMap::new(), vec![live(&a)], full, &BTreeSet::new());
            assert!(out.is_empty(), "full={full}");
        }
    }

    #[test]
    fn an_add_during_a_full_fetch_is_kept_and_untouched_absentees_go() {
        let (a, b, c) = (
            rem("Reminder/a", "t1", 10),
            rem("Reminder/b", "t1", 20),
            rem("Reminder/c", "t1", 5),
        );
        // c was cached and unchanged; the server no longer has it.
        let before = snapshot(&Cache {
            reminders: map(vec![c.clone()]),
            ..Cache::default()
        });
        let out = merge(&before, map(vec![b.clone(), c]), vec![live(&a)], true, &BTreeSet::new());
        assert_eq!(out.keys().collect::<Vec<_>>(), ["Reminder/a", "Reminder/b"]);
    }

    #[test]
    fn an_edit_during_the_fetch_wins_unless_the_fetched_copy_is_later() {
        let old = rem("Reminder/a", "t1", 10);
        let mine = rem("Reminder/a", "t2", 20);
        let before = snapshot(&Cache {
            reminders: map(vec![old.clone()]),
            ..Cache::default()
        });
        let out = merge(
            &before,
            map(vec![mine.clone()]),
            vec![live(&old)],
            false,
            &BTreeSet::new(),
        );
        assert_eq!(out["Reminder/a"].change_tag.as_deref(), Some("t2"));
        let theirs = rem("Reminder/a", "t3", 30);
        let out = merge(&before, map(vec![mine]), vec![live(&theirs)], false, &BTreeSet::new());
        assert_eq!(out["Reminder/a"].change_tag.as_deref(), Some("t3"));
    }
}
