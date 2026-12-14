//! Bring the catalog up to date with iCloud.
//!
//! With a zone change token in `meta`, ask `changes/zone` for what changed
//! since. Without one, or when that endpoint errors (it is not verified
//! against Apple for PrimarySync from the web), list everything with
//! `records/query` and store a fresh token from `zones/list`.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crate::catalog::{ACCOUNT_DSID_KEY, Catalog, LAST_SYNC_KEY, SYNC_TOKEN_KEY};
use crate::cloudkit::{
    Album, AssetPart, CloudKit, Indexing, LIST_ALL, MasterInfo, Paired, Record, Relation, pair_assets,
};
use crate::config::Dirs;
use crate::thumbs;
use crate::transport::{Error, Result, Transport};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Full,
    Incremental,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub mode: Mode,
    /// Assets inserted or updated.
    pub assets: usize,
    /// Assets that left the library (deleted, expunged, or gone from a full listing).
    pub removed: usize,
    pub albums: usize,
    /// Why the incremental path was abandoned, if it was.
    pub fell_back: Option<String>,
    /// The Apple ID DSID this sync was bound to, when known.
    pub account_dsid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    Albums,
    Assets(usize),
    AlbumMembers { done: usize, total: usize },
    Changes(usize),
}

/// Verifies that the sync transport has not been reset or switched to another
/// Apple account, and that `cat` (when given) still belongs to `bound_dsid`.
fn ensure_account_bound(ck: &CloudKit, bound_dsid: Option<&str>, cat: Option<&Catalog>) -> Result<()> {
    ck.check_current()?;
    let current = ck.account_dsid()?;
    if current.as_deref() != bound_dsid {
        return Err(Error::AccountChanged);
    }
    if let (Some(expected), Some(cat)) = (bound_dsid, cat)
        && cat.meta(ACCOUNT_DSID_KEY)?.as_deref() != Some(expected)
    {
        return Err(Error::AccountChanged);
    }
    Ok(())
}

/// Sync once: incrementally when a token is stored and `force_full` is off
/// (`icloud photos sync --full` sets it), else a full listing; a full
/// listing too for a catalog made before it kept what a search goes by
/// ([`Catalog::details_pending`]), once.
/// `SignInRequired`, account switches, and transient transport/session failures
/// always propagate; other incremental errors fall back to a full listing.
pub fn sync(ck: &CloudKit, cat: &mut Catalog, force_full: bool, progress: &dyn Fn(Progress)) -> Result<Report> {
    ck.check_current()?;
    let bound_dsid = ck.account_dsid()?;
    if let Some(dsid) = bound_dsid.as_deref() {
        ensure_account_bound(ck, bound_dsid.as_deref(), None)?;
        cat.switch_account(dsid)?;
    }
    // A catalog whose items do not say yet what a search goes by is listed whole.
    let token = if force_full || cat.details_pending()? {
        None
    } else {
        cat.meta(SYNC_TOKEN_KEY)?
    };
    let fell_back = match token {
        Some(token) => match incremental_for_account(ck, cat, &token, bound_dsid.as_deref(), progress) {
            Ok(mut report) => {
                report.account_dsid = bound_dsid.clone();
                return finish(ck, bound_dsid.as_deref(), cat, report);
            }
            Err(e) if e.is_sign_in() || e.is_transient() || e.is_account_changed() => return Err(e),
            Err(e) => Some(e.to_string()),
        },
        None => None,
    };
    let mut report = full_for_account(ck, cat, bound_dsid.as_deref(), progress)?;
    report.fell_back = fell_back;
    report.account_dsid = bound_dsid.clone();
    finish(ck, bound_dsid.as_deref(), cat, report)
}

/// What the app and the CLI run: bind the transport to one account session,
/// open the catalog, sync it (`force_full` skips the incremental path), then
/// prune cached renditions of assets that left the library. A pruning failure
/// is logged, not returned.
pub fn run(t: &dyn Transport, dirs: &Dirs, force_full: bool, progress: &dyn Fn(Progress)) -> Result<Report> {
    let bound = t.bind_sync()?;
    let active: &dyn Transport = bound.as_deref().unwrap_or(t);
    let mut cat = Catalog::open(&dirs.catalog())?;
    let ck = CloudKit::connect(active)?;
    let report = sync(&ck, &mut cat, force_full, progress)?;
    ensure_account_bound(&ck, report.account_dsid.as_deref(), Some(&cat))?;
    if let Err(e) = thumbs::prune_cache(&cat, dirs, thumbs::MEDIUM_CACHE_CAP) {
        eprintln!("icloud-photos: pruning the cache: {e}");
    }
    Ok(report)
}

/// How long a restore is remembered once the item is back in the library:
/// far longer than a killed `restore` waits to be run again.
pub const RESTORE_REMEMBERED: i64 = 24 * 60 * 60;

fn finish(ck: &CloudKit, bound_dsid: Option<&str>, cat: &Catalog, report: Report) -> Result<Report> {
    ensure_account_bound(ck, bound_dsid, Some(cat))?;
    let now = icloud_session::time::now_secs();
    cat.set_meta(LAST_SYNC_KEY, Some(&now.to_string()))?;
    cat.forget_restored(now as i64 - RESTORE_REMEMBERED)?;
    Ok(report)
}

/// List the whole library. The token is read *before* listing so changes
/// made during the listing come round again on the next incremental sync.
pub fn full(ck: &CloudKit, cat: &mut Catalog, progress: &dyn Fn(Progress)) -> Result<Report> {
    let bound_dsid = ck.account_dsid()?;
    full_for_account(ck, cat, bound_dsid.as_deref(), progress)
}

fn full_for_account(
    ck: &CloudKit,
    cat: &mut Catalog,
    bound_dsid: Option<&str>,
    progress: &dyn Fn(Progress),
) -> Result<Report> {
    let token = match ck.zone_sync_token() {
        Ok(t) => t,
        Err(e) if e.is_sign_in() || e.is_transient() || e.is_account_changed() => return Err(e),
        Err(_) => None,
    };
    wait_for_index(ck, INDEX_CHECKS, INDEX_PAUSE)?;

    progress(Progress::Albums);
    let albums = ck.albums()?;

    let mut assets = Vec::new();
    let mut orphans: Vec<AssetPart> = Vec::new();
    let mut spare: HashMap<String, MasterInfo> = HashMap::new();
    ck.list_assets(LIST_ALL, &[], |records| {
        let page = pair_assets(records);
        assets.extend(page.assets);
        orphans.extend(page.orphans);
        spare.extend(page.lone_masters.into_iter().map(|m| (m.master_id.clone(), m)));
        progress(Progress::Assets(assets.len()));
        Ok(())
    })?;
    // A page boundary can split an asset from its master: join across pages,
    // and look up whatever is still missing.
    let missing: Vec<&str> = orphans
        .iter()
        .map(|o| o.master_id.as_str())
        .filter(|id| !spare.contains_key(*id))
        .collect();
    if !missing.is_empty() {
        spare.extend(lookup(ck, missing.into_iter())?);
    }
    for o in orphans {
        if let Some(m) = spare.get(&o.master_id) {
            let m = m.clone();
            assets.push(o.with_master(m));
        }
    }

    let mut members = Vec::with_capacity(albums.len());
    for (i, album) in albums.iter().enumerate() {
        progress(Progress::AlbumMembers {
            done: i,
            total: albums.len(),
        });
        members.push(ck.album_members(&album.id)?);
    }

    cat.transaction(|cat| {
        ensure_account_bound(ck, bound_dsid, Some(cat))?;
        let mut seen = HashSet::new();
        for a in &assets {
            cat.upsert_asset(a)?;
            seen.insert(a.id.clone());
        }
        let removed = cat.mark_missing_deleted(&seen)?;
        cat.replace_albums(&albums)?;
        for (album, rels) in albums.iter().zip(&members) {
            cat.set_album_members(&album.id, rels)?;
        }
        cat.set_meta(SYNC_TOKEN_KEY, token.as_deref())?;
        cat.details_listed()?;
        Ok(Report {
            mode: Mode::Full,
            assets: assets.len(),
            removed,
            albums: albums.len(),
            fell_back: None,
            account_dsid: bound_dsid.map(str::to_owned),
        })
    })
}

/// How many times a full listing asks whether the library is indexed, and how
/// far apart, before it gives up. Apple's answer changes from call to call:
/// on the accounts [`Indexing::lists`] tells of, RUNNING for up to about 20
/// seconds at a time between FAILED answers (icloud_photos_downloader#1361).
pub const INDEX_CHECKS: usize = 10;
pub const INDEX_PAUSE: Duration = Duration::from_secs(4);

/// Ask up to `checks` times, `pause` apart, until Apple's answer lets the
/// library be listed in full; else fail with what it said last, and nothing
/// is listed: a listing taken while the library is still indexing may miss
/// items, which the sync token kept after it would never bring back.
pub fn wait_for_index(ck: &CloudKit, checks: usize, pause: Duration) -> Result<()> {
    let mut answer = ck.indexing()?;
    for _ in 1..checks {
        if answer.lists() {
            return Ok(());
        }
        std::thread::sleep(pause);
        answer = ck.indexing()?;
    }
    let why = match answer {
        _ if answer.lists() => return Ok(()),
        Indexing::Failed(error) if error.is_empty() => {
            "iCloud Photos could not index this library; try again later".into()
        }
        Indexing::Failed(error) => format!("iCloud Photos could not index this library ({error}); try again later"),
        Indexing::Running(Some(done)) if done > 0 => {
            format!("iCloud Photos is still indexing this library ({done}% done); try again in a few minutes")
        }
        Indexing::Running(_) | Indexing::Finished => {
            "iCloud Photos is still indexing this library; try again in a few minutes".into()
        }
    };
    Err(Error::Other(why))
}

fn lookup<'a>(ck: &CloudKit, ids: impl Iterator<Item = &'a str>) -> Result<HashMap<String, MasterInfo>> {
    let ids: Vec<&str> = ids.collect::<HashSet<_>>().into_iter().collect();
    let mut out = HashMap::new();
    for chunk in ids.chunks(100) {
        for m in ck.lookup_masters(chunk)? {
            out.insert(m.master_id.clone(), m);
        }
    }
    Ok(out)
}

/// Apply `changes/zone` pages until `moreComing` is false. Nothing is written
/// unless every page arrived, so a failure midway leaves the old token valid.
pub fn incremental(ck: &CloudKit, cat: &mut Catalog, token: &str, progress: &dyn Fn(Progress)) -> Result<Report> {
    let bound_dsid = ck.account_dsid()?;
    incremental_for_account(ck, cat, token, bound_dsid.as_deref(), progress)
}

fn incremental_for_account(
    ck: &CloudKit,
    cat: &mut Catalog,
    token: &str,
    bound_dsid: Option<&str>,
    progress: &dyn Fn(Progress),
) -> Result<Report> {
    let mut records: Vec<Record> = Vec::new();
    let mut token = token.to_owned();
    for _ in 0..10_000 {
        let page = ck.zone_changes(Some(&token))?;
        records.extend(page.records);
        progress(Progress::Changes(records.len()));
        let advanced = page.sync_token != token;
        token = page.sync_token;
        if !page.more_coming {
            return apply_changes(ck, cat, records, &token, bound_dsid);
        }
        if !advanced {
            return Err(Error::Other(
                "iCloud reported more changes without advancing the sync token".into(),
            ));
        }
    }
    Err(Error::Other("incremental sync did not end".into()))
}

/// Apply one batch of changed records and store the new token, atomically.
fn apply_changes(
    ck: &CloudKit,
    cat: &mut Catalog,
    all: Vec<Record>,
    new_token: &str,
    bound_dsid: Option<&str>,
) -> Result<Report> {
    // Later changes to the same record win, in the place of its first one.
    let mut at: HashMap<String, usize> = HashMap::with_capacity(all.len());
    let mut records: Vec<Record> = Vec::with_capacity(all.len());
    for r in all {
        match at.get(&r.name) {
            Some(&i) => records[i] = r,
            None => {
                at.insert(r.name.clone(), records.len());
                records.push(r);
            }
        }
    }

    let Paired {
        assets: paired,
        orphans,
        lone_masters,
    } = pair_assets(&records);

    // Orphan assets we have never seen need their master from the server.
    let unknown: Vec<&AssetPart> = orphans
        .iter()
        .filter(|o| !o.deleted && cat.asset(&o.id).ok().flatten().is_none())
        .collect();
    let fetched = if unknown.is_empty() {
        HashMap::new()
    } else {
        lookup(ck, unknown.iter().map(|o| o.master_id.as_str()))?
    };

    cat.transaction(|cat| {
        ensure_account_bound(ck, bound_dsid, Some(cat))?;
        let mut report = Report {
            mode: Mode::Incremental,
            assets: 0,
            removed: 0,
            albums: 0,
            fell_back: None,
            account_dsid: bound_dsid.map(str::to_owned),
        };
        // `removed` counts the assets that were in the library until now.
        for a in &paired {
            let was_visible = a.deleted && cat.is_visible(&a.id)?;
            cat.upsert_asset(a)?;
            if a.deleted {
                report.removed += was_visible as usize
            } else {
                report.assets += 1
            }
        }
        for m in &lone_masters {
            cat.update_master(m)?;
        }
        for o in &orphans {
            let was_visible = o.deleted && cat.is_visible(&o.id)?;
            if cat.update_asset_part(o)? {
                if o.deleted {
                    report.removed += was_visible as usize
                } else {
                    report.assets += 1
                }
            } else if let Some(m) = fetched.get(&o.master_id) {
                cat.upsert_asset(&o.clone().with_master(m.clone()))?;
                report.assets += 1;
            }
        }
        for r in &records {
            if r.deleted || r.record_type.is_none() {
                report.removed += cat.apply_tombstone(&r.name)?;
                continue;
            }
            match r.record_type.as_deref() {
                Some("CPLAlbum") => {
                    if let Some(album) = Album::from_record(r) {
                        cat.upsert_album(&album)?;
                        report.albums += 1;
                    }
                }
                Some("CPLContainerRelation") => {
                    if let Some(rel) = Relation::from_record(r) {
                        cat.apply_relation(&rel)?;
                    }
                }
                _ => {}
            }
        }
        cat.set_meta(SYNC_TOKEN_KEY, Some(new_token))?;
        Ok(report)
    })
}
