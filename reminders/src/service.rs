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

use crate::cloudkit::{self, Budget, CloudKit, Error, Record, Result, SessionTransport, Zone};
use crate::due::Due;
use crate::model::{self, Change, List, Parsed, Reminder};
use crate::store::{Cache, SharedZone, Store};

/// A background run syncs when the last sync is older than this.
/// Longer than `icloud-sessiond`'s 5-minute idle exit so the daemon can sleep
/// between background syncs while matching Notes' 15-minute cadence.
pub const SYNC_EVERY: Duration = Duration::from_secs(15 * 60);

/// What reading the lists others shared with the account may take in one
/// sync, the listing of their zones and every zone together: requests,
/// records, time. Some lists and a few hundred reminders take a dozen
/// requests and a few seconds; a shared zone whose answers never end stops
/// here, and the account's own reminders are saved all the same.
pub const SHARED_BUDGET: (usize, usize, Duration) = (1_000, 100_000, Duration::from_secs(120));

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
    /// own reminders still sync. The listing and the zones share one
    /// [`SHARED_BUDGET`] of requests, records and time; the zones it does not
    /// reach fail so. Signed out fails the sync, as ever.
    pub fn sync(&self, full: bool) -> Result<SyncReport> {
        // The signed-in account's dsid: a cache of another account's data
        // is never shown.
        let account = self.t.with(|s| Ok(s.dsid().to_owned()))?;
        let start = self.cache()?;
        let same = start.account == account;
        let before = if same { snapshot(&start) } else { Snapshot::new() };
        let own_token = start.sync_token.clone().filter(|_| same && !full);
        let own = fetch_zone(&CloudKit::connect(self.t)?, own_token.as_deref(), &start.lists)?;

        // Others' zones: `None` when they could not be listed.
        let mut shared_errors = Vec::new();
        let (mut requests, records, time) = SHARED_BUDGET;
        if icloud_session::mock_url().is_some()
            && let Some(n) = std::env::var("ICLOUD_REMINDERS_SHARED_REQUESTS")
                .ok()
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|&n| n > 0)
        {
            requests = n;
        }
        let budget = Budget::new(requests, records, time);
        let listed = match CloudKit::shared_zones(self.t, &budget) {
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
            let fetched = CloudKit::connect_shared(self.t, zone.clone())
                .and_then(|ck| fetch_zone(&ck.within(&budget), token.as_deref(), &start.lists));
            match fetched {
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
        let mut fold = |mut f: Fetched, (current, cached): (BTreeMap<String, Reminder>, Vec<List>)| {
            // Attach tags and repeats before merge so a newer server reminder
            // that wins over a locally touched copy keeps its server metadata.
            for p in &mut f.reminders {
                if let Parsed::Live(r) = p {
                    r.tags = f.tags.get(&r.id).cloned().unwrap_or_default();
                    r.repeat = f.repeats.get(&r.id).cloned();
                }
            }
            // One a write touched during the fetch keeps its own, as in `merge`.
            let touched: BTreeSet<String> = current
                .iter()
                .filter(|(id, r)| before.get(*id) != Some(&r.change_tag))
                .map(|(id, _)| id.clone())
                .collect();
            let mut merged = merge(&before, current, f.reminders, f.full, &f.skipped_ids);
            for (id, r) in merged.iter_mut().filter(|(id, _)| !touched.contains(*id)) {
                r.tags = f.tags.remove(id).unwrap_or_default();
                r.repeat = f.repeats.remove(id);
            }
            out.append(&mut merged);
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

    /// What iCloud has now of the reminder `id`'s tags: its `HashtagIDs`
    /// (bare UUIDs), and of those the live ones as `(id, name, change tag)`.
    #[allow(clippy::type_complexity)]
    fn live_tags(&self, ck: &CloudKit, id: &str) -> Result<(Vec<String>, Vec<(String, String, Option<String>)>)> {
        let found = ck.lookup(&[id])?;
        let ids: Vec<String> = found
            .iter()
            .find(|r| r.name == id && r.error.is_none())
            .map(|r| r.strings("HashtagIDs"))
            .unwrap_or_default()
            .into_iter()
            .map(|i| i.trim_start_matches("Hashtag/").to_owned())
            .collect();
        if ids.is_empty() {
            return Ok((ids, Vec::new()));
        }
        let names: Vec<String> = ids.iter().map(|i| format!("Hashtag/{i}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let live = ck
            .lookup(&names)?
            .iter()
            .filter(|r| r.error.is_none())
            .filter_map(model::Linked::from_record)
            .filter_map(|l| match l {
                model::Linked::Tag {
                    id, name, change_tag, ..
                } => Some((id, name, change_tag)),
                model::Linked::Repeat { .. } => None,
            })
            .collect();
        Ok((ids, live))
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

    /// Stores a single fetched reminder record without clobbering the cached
    /// linked `tags` / `repeat` records that `lookup` does not return.
    fn store_fetched(&self, id: &str, mut live: Option<Reminder>) -> Result<Option<Reminder>> {
        let _lock = self.store.lock()?;
        let mut cache = self.cache()?;
        if let (Some(r), Some(old)) = (live.as_mut(), cache.reminders.get(id)) {
            r.tags = old.tags.clone();
            r.repeat = old.repeat.clone();
        }
        match &live {
            Some(r) => cache.reminders.insert(id.to_owned(), r.clone()),
            None => cache.reminders.remove(id),
        };
        self.store.save_cache(&cache)?;
        Ok(live)
    }

    /// A fresh copy of one reminder from iCloud; `None` when it is gone.
    fn fetch(&self, id: &str, owner: Option<&str>) -> Result<Option<Reminder>> {
        let ck = self.zone_of(owner)?;
        let live = saved_reminder(id, &ck.lookup(&[id])?)?;
        self.store_fetched(id, live)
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
        Ok(Some(self.store_fetched(id, live)?))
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
        self.add_under(uuid, list_id, title, notes, due, None)
    }

    /// [`Service::add_as`], as a subtask of the reminder `parent` when
    /// that is given (`Reminder/<UUID>`, of the same list).
    pub fn add_under(
        &self,
        uuid: &str,
        list_id: &str,
        title: &str,
        notes: &str,
        due: Option<&Due>,
        parent: Option<&str>,
    ) -> Result<Saved<Reminder>> {
        let list = self.cache()?.list(list_id).cloned();
        let owner = list.as_ref().and_then(|l| l.owner.clone());
        let replica = self.store.replica()?;
        let ck = self.zone_of(owner.as_deref())?;
        let op = model::create_op(uuid, list_id, title, notes, due, parent, &replica, now_ms());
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
        // The tags it has once written, when the changes say.
        let tags = changes.iter().find_map(|c| match c {
            Change::Tags(want) => Some(want),
            _ => None,
        });
        let write = |r: &Reminder, changes: &[Change]| {
            let now = now_ms();
            let mut changes: Vec<Change> = changes.to_vec();
            let mut ops = Vec::new();
            if let Some(want) = tags.filter(|_| changes.iter().any(|c| matches!(c, Change::Tags(_)))) {
                // Against what iCloud has now, so that a write whose answer
                // was lost is not made twice.
                let (ids, live) = self.live_tags(&ck, &r.id)?;
                let (mut ids, gone) = (ids, tags_gone(&live, want));
                ids.retain(|id| {
                    !gone
                        .iter()
                        .any(|(gone_id, _)| gone_id.trim_start_matches("Hashtag/") == id)
                });
                for (id, change_tag) in &gone {
                    ops.push(model::tag_delete_op(id, &r.id, change_tag.as_deref()));
                }
                let mut seen: BTreeSet<String> = live.iter().map(|t| t.1.to_lowercase()).collect();
                for name in want {
                    if !seen.insert(name.to_lowercase()) {
                        continue;
                    }
                    let uuid = new_uuid();
                    ops.push(model::tag_create_op(&uuid, &r.id, name, now));
                    ids.push(uuid);
                }
                if !ops.is_empty() {
                    changes.push(Change::HashtagIds(ids));
                }
            }
            changes.retain(|c| !matches!(c, Change::Tags(_)));
            if changes.is_empty() {
                // Its tags were as asked already.
                return ck.lookup(&[&r.id]);
            }
            ops.insert(0, model::update_op(r, &changes, &replica, now).map_err(Error::Other)?);
            ck.modify(ops).map_err(|e| view_only(e, owner, &r.title))
        };
        let carry = |mut live: Reminder| {
            live.tags = match tags {
                Some(want) => {
                    let kept = r.tags.iter().filter(|t| !model::tag_ok(t)).cloned();
                    model::sorted_tags(want.iter().cloned().chain(kept))
                }
                None => r.tags.clone(),
            };
            live.repeat = r.repeat.clone();
            live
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
                        value: Some(carry(fresh)),
                        warning: None,
                    });
                }
                write(&fresh, &left)?
            }
            other => other?,
        };
        let live = saved_reminder(&r.id, &records)?.map(carry);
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
                let mut fresh = saved_list(&l.id, &ck.lookup(&[&l.id])?)?;
                if let Some(updated) = fresh.as_mut() {
                    updated.sections = l.sections.clone();
                }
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
        let mut live = saved_list(&l.id, &records)?;
        if let Some(updated) = live.as_mut() {
            updated.sections = l.sections.clone();
        }
        Ok(Saved {
            warning: self.list_written(&l.id, live.as_ref()),
            value: live,
        })
    }
}

/// The live tags `(id, name, change tag)` that are not among `want` and
/// could have been written in a file ([`model::tag_ok`]): the ones a
/// [`Change::Tags`] deletes, as `(id, change tag)`.
fn tags_gone(live: &[(String, String, Option<String>)], want: &[String]) -> Vec<(String, Option<String>)> {
    live.iter()
        .filter(|(_, name, _)| model::tag_ok(name) && !want.iter().any(|w| w.to_lowercase() == name.to_lowercase()))
        .map(|(id, _, tag)| (id.clone(), tag.clone()))
        .collect()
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
    /// Every live tag and repeat of the zone, by reminder (they come whole
    /// each time, as lists do).
    tags: BTreeMap<String, Vec<String>>,
    repeats: BTreeMap<String, model::Repeat>,
}

/// Every `List` of `ck`'s zone, and its `Reminder` records changed since
/// `token` (all of them without one, or when it is refused).
fn fetch_zone(ck: &CloudKit, token: Option<&str>, cached: &[List]) -> Result<Fetched> {
    let (list_records, _) = ck.all_changes(&["List", "ListSection"], None)?;
    let section_names: BTreeMap<String, String> = list_records
        .iter()
        .filter(|r| r.is_type("ListSection") && !r.deleted && !r.flag("Deleted"))
        .filter_map(|r| {
            let name = r.text("DisplayName").or_else(|| r.text("CanonicalName"))?;
            Some((r.name.trim_start_matches("ListSection/").to_owned(), name))
        })
        .collect();
    let mut lists = Vec::new();
    let mut skipped = Vec::new();
    let mut skipped_ids = BTreeSet::new();
    for r in &list_records {
        match List::from_record(r) {
            Ok(Some(mut l)) => {
                let was = cached.iter().find(|c| c.id == l.id).map(|c| &c.sections);
                l.sections = sections(ck, r, was, &section_names);
                lists.push(l);
            }
            Ok(None) => {}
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
    let (linked, _) = ck.all_changes(&["Hashtag", "RecurrenceRule"], None)?;
    let mut tags: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut repeats = BTreeMap::new();
    for l in linked.iter().filter_map(model::Linked::from_record) {
        match l {
            model::Linked::Tag { reminder, name, .. } => tags.entry(reminder).or_default().push(name),
            model::Linked::Repeat { reminder, repeat } => {
                repeats.insert(reminder, repeat);
            }
        }
    }
    Ok(Fetched {
        tags: tags
            .into_iter()
            .map(|(id, names)| (id, model::sorted_tags(names)))
            .collect(),
        repeats,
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

/// The sections of the list whose record is `r`, which had `was`. Their two
/// assets are downloaded when the record names other ones than `was` was
/// read from; one that cannot be read leaves what `was` has, to be tried
/// again: sections are only shown, and a sync does not fail over them.
fn sections(
    ck: &CloudKit,
    r: &Record,
    was: Option<&model::Sections>,
    names: &BTreeMap<String, String>,
) -> model::Sections {
    let asset = |key: &str| {
        let v = r.value(key)?;
        Some((
            v.get("downloadURL")?.as_str()?,
            v.get("fileChecksum").and_then(serde_json::Value::as_str).unwrap_or(""),
        ))
    };
    let order = asset("SectionIDsOrderingAsData");
    let members = asset("MembershipsOfRemindersInSectionsAsData");
    let Some((order_url, order_sum)) = order else {
        return model::Sections::default();
    };
    let sum = format!("{order_sum}:{}", members.map_or("", |(_, sum)| sum));
    let mut out = match was {
        Some(was) if was.sum == sum && sum != ":" => was.clone(),
        _ => {
            let read = || -> Result<model::Sections> {
                Ok(model::Sections {
                    sum,
                    order: model::Sections::read_order(&ck.asset_json(order_url)?),
                    of: match members {
                        Some((url, _)) => model::Sections::read_members(&ck.asset_json(url)?),
                        None => BTreeMap::new(),
                    },
                    names: BTreeMap::new(),
                })
            };
            match read() {
                Ok(s) => s,
                Err(_) => was.cloned().unwrap_or_default(),
            }
        }
    };
    out.names = out
        .order
        .iter()
        .filter_map(|id| Some((id.clone(), names.get(id)?.clone())))
        .collect();
    out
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
/// another process: `cli/tests/reminders_folder_model.rs` runs each case both ways, so an
/// outcome that hangs on which of two reminders has the lower ID shows. A
/// release build has no hook.
pub const UUID_ORDER: &str = "ICLOUD_REMINDERS_UUID_ORDER";

/// A new reminder's UUID, as Apple's are written.
pub fn new_uuid() -> String {
    let id = icloud_session::uuid::Uuid::new_v4();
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
        return icloud_session::uuid::Uuid::from_u64_pair(key, rest)
            .to_string()
            .to_uppercase();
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
        Change::Priority(p) => r.priority == *p,
        Change::Flagged(f) => r.flagged == *f,
        // Checked against iCloud's `Hashtag` records when written.
        Change::Tags(_) | Change::HashtagIds(_) => false,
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
            tags: Vec::new(),
            repeat: None,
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
        let dir = icloud_session::temp::tempdir().unwrap();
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
