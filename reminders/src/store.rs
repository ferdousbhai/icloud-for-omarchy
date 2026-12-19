//! What this computer keeps, in `~/.local/share/icloud-reminders/`:
//!
//! - `cache.json`: the lists and reminders as last synced, the zone's sync
//!   token and the account (dsid) they belong to. Only a cache: iCloud
//!   holds the reminders, and a sync rebuilds it. No credentials: the
//!   iCloud session is icloud-session's, fetched over D-Bus per request.
//! - `notified.json`: which reminders have notified, for which due time.
//! - `replica`: this computer's ID in `ResolutionTokenMap`.
//! - `folder.json`: the Markdown folder ([`crate::folder`]): each list's
//!   file as last written, and the lines being added. `folder.lock` is held over a folder run, which
//!   takes `lock` itself for each write.
//! - `left-icloud.json`: there once the reminders left iCloud on this
//!   computer (`icloud reminders leave`); `files-waiting.json` then holds
//!   what the files-only timer saw waiting to fall due ([`crate::files`]).
//! - `lock`: `flock`ed around every read-modify-write of those, so the
//!   window, the command line and the background timer never interleave.
//!
//! Files are replaced whole (a temp file, then rename). One that does not
//! parse is an error naming it, never silently reset.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use icloud_app::leave::Left;
use icloud_app::store;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use crate::files::Waiting;
use crate::folder;

/// `icloud_app::leave`'s record of leaving iCloud, in the data directory.
const LEFT_FILE: &str = "left-icloud.json";
use crate::model::{List, Reminder};

/// Bumped when `cache.json` changes shape; an older one is synced afresh.
/// 2: lists and reminders others shared with the account (`owner`, `shared_zones`).
const CACHE_VERSION: u32 = 2;

/// A zone someone else shared with the account, as last synced.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct SharedZone {
    /// The zone's name in its owner's database (`Reminders`).
    pub name: String,
    /// changes/zone's token for its Reminder records.
    pub sync_token: Option<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Cache {
    pub version: u32,
    /// The dsid the cache belongs to.
    pub account: String,
    /// changes/zone's token for the account's own zone's Reminder records.
    pub sync_token: Option<String>,
    /// The zones others shared with the account, by owner
    /// ([`crate::model::List::owner`]).
    #[serde(default)]
    pub shared_zones: BTreeMap<String, SharedZone>,
    /// When the last sync finished (Unix ms).
    pub synced_ms: Option<i64>,
    pub lists: Vec<List>,
    /// By id (`Reminder/<UUID>`).
    pub reminders: BTreeMap<String, Reminder>,
}

impl Cache {
    pub fn list(&self, id: &str) -> Option<&List> {
        self.lists.iter().find(|l| l.id == id)
    }

    /// Where an add that names no list goes: the account's only list, if
    /// it has just one. The records hold no "default list": pyicloud's
    /// `Account` record has only `Name`, and neither it, go-icloud's wire
    /// contracts nor any other client reads one (Tooker/icloud-reminders-cli
    /// makes `--list` required). So with several lists the caller must name
    /// one; a list's name is never taken as a sign that it is the default.
    /// Lists others shared with the account do not count: nothing is added
    /// to those.
    pub fn only_list(&self) -> Option<&List> {
        let mut own = self.lists.iter().filter(|l| l.owner.is_none() && !l.group);
        match (own.next(), own.next()) {
            (Some(only), None) => Some(only),
            _ => None,
        }
    }

    /// The reminders `keep` takes: due ones by due time, then undated ones
    /// in their list's own order.
    pub fn sorted(&self, local: &TimeZone, keep: impl Fn(&Reminder) -> bool) -> Vec<&Reminder> {
        let orders: std::collections::HashMap<&str, std::collections::HashMap<&str, usize>> = self
            .lists
            .iter()
            .map(|l| {
                (
                    l.id.as_str(),
                    l.order.iter().enumerate().map(|(i, id)| (id.as_str(), i)).collect(),
                )
            })
            .collect();
        let position = |r: &Reminder| {
            orders
                .get(r.list_id.as_str())
                .and_then(|o| o.get(r.uuid()).copied())
                .unwrap_or(usize::MAX)
        };
        let mut rows: Vec<&Reminder> = self.reminders.values().filter(|r| keep(r)).collect();
        rows.sort_by_cached_key(|r| {
            (
                r.due.as_ref().map_or(i64::MAX, |d| d.instant(local).as_millisecond()),
                position(r),
                r.created_ms,
            )
        });
        rows
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notified {
    /// False until a background run has seen a synced cache, which marks
    /// what is already due as notified instead of showing every overdue
    /// reminder at once.
    pub started: bool,
    /// The dsid `started` and `fired` are for; another account starts over.
    pub account: String,
    /// Reminder id to the due instant (Unix ms) it notified for.
    pub fired: BTreeMap<String, i64>,
    /// When a background run last tried to sync (Unix ms), succeeded or
    /// not: a signed-out or offline machine is not retried every minute.
    pub sync_attempt_ms: Option<i64>,
}

pub struct Store {
    dir: PathBuf,
}

pub use icloud_app::store::Lock;

impl Store {
    pub fn new(dir: PathBuf) -> Store {
        Store { dir }
    }

    /// `$XDG_DATA_HOME/icloud-reminders` (`~/.local/share/icloud-reminders`).
    pub fn default_dir() -> Option<PathBuf> {
        store::data_dir("icloud-reminders")
    }

    pub fn lock(&self) -> io::Result<Lock> {
        store::lock(&self.dir, "lock")
    }

    /// The cache: empty when there is none yet, or when an older version
    /// of the app wrote it (the next sync then fetches everything).
    pub fn cache(&self) -> io::Result<Cache> {
        Ok(store::read_json_version(&self.dir.join("cache.json"), CACHE_VERSION)?.unwrap_or_default())
    }

    pub fn save_cache(&self, cache: &Cache) -> io::Result<()> {
        #[derive(Serialize)]
        struct VersionedCache<'a> {
            version: u32,
            account: &'a str,
            sync_token: &'a Option<String>,
            shared_zones: &'a BTreeMap<String, SharedZone>,
            synced_ms: Option<i64>,
            lists: &'a [List],
            reminders: &'a BTreeMap<String, Reminder>,
        }
        let versioned = VersionedCache {
            version: CACHE_VERSION,
            account: &cache.account,
            sync_token: &cache.sync_token,
            shared_zones: &cache.shared_zones,
            synced_ms: cache.synced_ms,
            lists: &cache.lists,
            reminders: &cache.reminders,
        };
        store::write_json(&self.dir.join("cache.json"), &versioned)
    }

    /// What has notified; empty before the first background run.
    pub fn notified(&self) -> io::Result<Notified> {
        Ok(store::read_json(&self.dir.join("notified.json"))?.unwrap_or_default())
    }

    pub fn save_notified(&self, n: &Notified) -> io::Result<()> {
        store::write_json(&self.dir.join("notified.json"), n)
    }

    /// The Markdown folder's state; `None` before its first run.
    pub fn folder(&self) -> io::Result<Option<folder::State>> {
        store::read_json(&self.dir.join("folder.json"))
    }

    pub fn save_folder(&self, state: &folder::State) -> io::Result<()> {
        store::write_json(&self.dir.join("folder.json"), state)
    }

    /// Whether the reminders left iCloud on this computer
    /// (`icloud reminders leave`): `left-icloud.json`, as
    /// `icloud_app::leave::left` reads it for the default directory.
    pub fn left(&self) -> io::Result<Option<Left>> {
        store::read_json(&self.dir.join(LEFT_FILE))
    }

    pub fn save_left(&self, folder: &Path) -> io::Result<Left> {
        let at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let left = Left {
            version: 1,
            at,
            folder: folder.to_path_buf(),
        };
        store::write_json(&self.dir.join(LEFT_FILE), &left)?;
        Ok(left)
    }

    /// What the files-only timer saw waiting ([`crate::files`]).
    pub fn waiting(&self) -> io::Result<Waiting> {
        Ok(store::read_json(&self.dir.join("files-waiting.json"))?.unwrap_or_default())
    }

    pub fn save_waiting(&self, w: &Waiting) -> io::Result<()> {
        store::write_json(&self.dir.join("files-waiting.json"), w)
    }

    /// Held over a whole folder run, so two never work on the same files.
    pub fn folder_lock(&self) -> io::Result<Lock> {
        store::lock(&self.dir, "folder.lock")
    }

    /// This computer's replica ID, made the first time it is needed.
    pub fn replica(&self) -> io::Result<String> {
        let path = self.dir.join("replica");
        match fs::read_to_string(&path) {
            Ok(s) => match icloud_session::uuid::Uuid::parse_str(s.trim()) {
                Ok(_) => Ok(s.trim().to_owned()),
                Err(e) => Err(store::damaged(&path, e)),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let id = icloud_session::uuid::Uuid::new_v4().to_string().to_uppercase();
                store::write_atomic(&path, id.as_bytes())?;
                Ok(id)
            }
            Err(e) => Err(e),
        }
    }
}
