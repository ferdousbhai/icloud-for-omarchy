//! Local catalog: `~/.local/share/icloud-photos/catalog.db`.
//!
//! One connection per thread (SQLite WAL); the UI reads, the sync and
//! download threads write.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};

use crate::cloudkit::{Album, Asset, AssetPart, Details, Kind, MasterInfo, Relation, Resource, SUBTYPE_SCREENSHOT};
use crate::transport::Result;

pub const SYNC_TOKEN_KEY: &str = "zone_sync_token";
pub const LAST_SYNC_KEY: &str = "last_sync";
pub const ACCOUNT_DSID_KEY: &str = "account_dsid";
/// Set while the items of a catalog made before the search columns have not
/// been listed again: what they say of themselves is not here yet, and the
/// next sync is a full listing whatever change token is kept.
const DETAILS_PENDING_KEY: &str = "details_pending";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS assets(
  id TEXT PRIMARY KEY,
  master_id TEXT NOT NULL,
  filename TEXT NOT NULL,
  created INTEGER NOT NULL,
  size INTEGER NOT NULL DEFAULT 0,
  w INTEGER NOT NULL DEFAULT 0,
  h INTEGER NOT NULL DEFAULT 0,
  kind TEXT NOT NULL DEFAULT 'photo',
  is_live INTEGER NOT NULL DEFAULT 0,
  local_path TEXT NULL,
  live_path TEXT NULL,
  thumb_path TEXT NULL,
  medium_path TEXT NULL,
  deleted INTEGER NOT NULL DEFAULT 0,
  change_tag TEXT NULL,
  orig_url TEXT NULL, orig_type TEXT NULL,
  thumb_url TEXT NULL, medium_url TEXT NULL, live_url TEXT NULL, live_type TEXT NULL,
  live_size INTEGER NOT NULL DEFAULT 0,
  favorite INTEGER NOT NULL DEFAULT 0,
  subtype INTEGER NOT NULL DEFAULT 0,
  duration_ms INTEGER NOT NULL DEFAULT 0,
  title TEXT NULL,
  caption TEXT NULL,
  keywords TEXT NULL,
  lat REAL NULL,
  lon REAL NULL
);
CREATE INDEX IF NOT EXISTS assets_by_date ON assets(deleted, created DESC, id);
CREATE INDEX IF NOT EXISTS assets_by_master ON assets(master_id);
CREATE TABLE IF NOT EXISTS albums(
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  position INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS album_assets(
  album_id TEXT NOT NULL,
  asset_id TEXT NOT NULL,
  relation_id TEXT NULL,
  PRIMARY KEY(album_id, asset_id)
);
CREATE INDEX IF NOT EXISTS album_assets_by_asset ON album_assets(asset_id);
CREATE INDEX IF NOT EXISTS album_assets_by_relation ON album_assets(relation_id);
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT);
-- The download threads ask whether a library path is already an asset
-- (`path_taken`) for every candidate name, and pruning the medium cache forgets files by
-- path: index the paths, only the rows that have one.
CREATE INDEX IF NOT EXISTS assets_by_local_path ON assets(local_path) WHERE local_path IS NOT NULL;
CREATE INDEX IF NOT EXISTS assets_by_live_path ON assets(live_path) WHERE live_path IS NOT NULL;
CREATE INDEX IF NOT EXISTS assets_by_medium_path ON assets(medium_path) WHERE medium_path IS NOT NULL;
";

/// What a search goes by ([`Details`]), which came after the table: the
/// columns an older catalog gains, each with its declaration.
const DETAIL_COLUMNS: &[(&str, &str)] = &[
    ("favorite", "INTEGER NOT NULL DEFAULT 0"),
    ("subtype", "INTEGER NOT NULL DEFAULT 0"),
    ("duration_ms", "INTEGER NOT NULL DEFAULT 0"),
    ("title", "TEXT NULL"),
    ("caption", "TEXT NULL"),
    ("keywords", "TEXT NULL"),
    ("lat", "REAL NULL"),
    ("lon", "REAL NULL"),
];

/// Add `column` to the assets of a catalog made before it. Whether this connection added it.
fn add_column(conn: &Connection, column: &str, declaration: &str) -> rusqlite::Result<bool> {
    let has = || {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('assets') WHERE name = ?1)",
            [column],
            |r| r.get::<_, bool>(0),
        )
    };
    if has()? {
        return Ok(false);
    }
    match conn.execute(&format!("ALTER TABLE assets ADD COLUMN {column} {declaration}"), []) {
        Ok(_) => Ok(true),
        // Another connection may have added it meanwhile.
        Err(_) if has()? => Ok(false),
        Err(e) => Err(e),
    }
}

/// Create the tables and indexes; an older catalog gains what it lacks.
fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA)?;
    // The Live Photo video's size came later; 0 (not known) until a sync
    // brings the master again.
    add_column(conn, "live_size", "INTEGER NOT NULL DEFAULT 0")?;
    let mut gained = false;
    for (column, declaration) in DETAIL_COLUMNS {
        gained |= add_column(conn, column, declaration)?;
    }
    if gained {
        // An incremental sync brings only what changed, so the assets already
        // here would never say whether they are a favourite or where they
        // were taken: marked, and the next sync lists all (`details_pending`).
        conn.execute(
            "INSERT INTO meta(key, value) SELECT ?1, '1' WHERE EXISTS(SELECT 1 FROM assets)
             ON CONFLICT(key) DO NOTHING",
            [DETAILS_PENDING_KEY],
        )?;
    }
    conn.execute_batch("PRAGMA temp_store = MEMORY; PRAGMA mmap_size = 67108864;")?;
    conn.set_prepared_statement_cache_capacity(32);
    Ok(())
}

/// A catalog row, as the UI and downloaders see it.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: String,
    pub master_id: String,
    pub filename: String,
    pub created: i64,
    pub size: i64,
    pub w: i64,
    pub h: i64,
    pub kind: Kind,
    pub is_live: bool,
    pub local_path: Option<PathBuf>,
    pub live_path: Option<PathBuf>,
    pub thumb_path: Option<PathBuf>,
    pub medium_path: Option<PathBuf>,
    pub deleted: bool,
    pub change_tag: Option<String>,
    pub orig_url: Option<String>,
    pub orig_type: Option<String>,
    pub thumb_url: Option<String>,
    pub medium_url: Option<String>,
    pub live_url: Option<String>,
    pub live_type: Option<String>,
    /// The Live Photo video's size in bytes as iCloud reports it; 0 when
    /// not known.
    pub live_size: i64,
    /// What a search goes by: favourite, subtype, length, title, caption, keywords, place.
    pub details: Details,
}

/// The kind an item is shown and asked for as: one of four.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    /// A still that is neither of the two below.
    Photo,
    Video,
    /// A Live Photo: a still with its few seconds of video.
    Live,
    Screenshot,
}

impl Shown {
    pub fn as_str(self) -> &'static str {
        match self {
            Shown::Photo => "photo",
            Shown::Video => "video",
            Shown::Live => "live",
            Shown::Screenshot => "screenshot",
        }
    }

    /// The same sorting as [`Row::shown`], for a query.
    fn sql(self) -> String {
        match self {
            Shown::Video => "kind = 'video'".into(),
            Shown::Screenshot => format!("kind != 'video' AND subtype = {SUBTYPE_SCREENSHOT}"),
            Shown::Live => format!("kind != 'video' AND subtype != {SUBTYPE_SCREENSHOT} AND is_live = 1"),
            Shown::Photo => format!("kind != 'video' AND subtype != {SUBTYPE_SCREENSHOT} AND is_live = 0"),
        }
    }
}

impl Row {
    pub fn shown(&self) -> Shown {
        match (self.kind, self.details.subtype, self.is_live) {
            (Kind::Video, ..) => Shown::Video,
            (Kind::Photo, SUBTYPE_SCREENSHOT, _) => Shown::Screenshot,
            (Kind::Photo, _, true) => Shown::Live,
            (Kind::Photo, _, false) => Shown::Photo,
        }
    }

    /// Whether the original is a format the viewer shows as is (JPEG, PNG).
    pub fn viewable_original(&self) -> bool {
        matches!(self.orig_type.as_deref(), Some("public.jpeg" | "public.png"))
    }
}

macro_rules! row_columns {
    () => {
        "id, master_id, filename, created, size, w, h, kind, is_live, local_path, live_path, \
         thumb_path, medium_path, deleted, change_tag, orig_url, orig_type, thumb_url, medium_url, live_url, live_type, \
         live_size, favorite, subtype, duration_ms, title, caption, keywords, lat, lon"
    };
}

const ROW_COLUMNS: &str = row_columns!();

/// Keywords are kept one a line.
fn keywords_text(d: &Details) -> Option<String> {
    (!d.keywords.is_empty()).then(|| d.keywords.join("\n"))
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    let path = |i: usize| r.get::<_, Option<String>>(i).map(|p| p.map(PathBuf::from));
    Ok(Row {
        id: r.get(0)?,
        master_id: r.get(1)?,
        filename: r.get(2)?,
        created: r.get(3)?,
        size: r.get(4)?,
        w: r.get(5)?,
        h: r.get(6)?,
        kind: Kind::parse(r.get_ref(7)?.as_str()?),
        is_live: r.get::<_, i64>(8)? != 0,
        local_path: path(9)?,
        live_path: path(10)?,
        thumb_path: path(11)?,
        medium_path: path(12)?,
        deleted: r.get::<_, i64>(13)? != 0,
        change_tag: r.get(14)?,
        orig_url: r.get(15)?,
        orig_type: r.get(16)?,
        thumb_url: r.get(17)?,
        medium_url: r.get(18)?,
        live_url: r.get(19)?,
        live_type: r.get(20)?,
        live_size: r.get(21)?,
        details: Details {
            favorite: r.get::<_, i64>(22)? != 0,
            subtype: r.get(23)?,
            duration_ms: r.get(24)?,
            title: r.get(25)?,
            caption: r.get(26)?,
            keywords: r
                .get_ref(27)?
                .as_str_or_null()?
                .map(|k| k.lines().map(str::to_owned).collect())
                .unwrap_or_default(),
            place: r.get::<_, Option<f64>>(28)?.zip(r.get::<_, Option<f64>>(29)?),
        },
    })
}

/// What the photo grid needs of an asset ([`Catalog::grid_assets`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridRow {
    pub id: String,
    pub created: i64,
    pub thumb_path: Option<PathBuf>,
    pub kind: Kind,
    pub is_live: bool,
    pub filename: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumRow {
    pub id: String,
    pub name: String,
    pub count: i64,
}

/// What [`Catalog::search`] narrows by in the query itself.
#[derive(Debug, Clone, Default)]
pub struct Find {
    /// Only this album, by id.
    pub album: Option<String>,
    /// Taken at or after (Unix seconds).
    pub since: Option<i64>,
    /// Taken before (Unix seconds).
    pub before: Option<i64>,
    pub kind: Option<Shown>,
    /// Only favourites.
    pub favorite: bool,
    /// Only items that say where they were taken.
    pub placed: bool,
}

pub struct Catalog {
    conn: Connection,
}

impl Catalog {
    pub fn open(path: &Path) -> Result<Catalog> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(10))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        init(&conn)?;
        Ok(Catalog { conn })
    }

    pub fn open_in_memory() -> Result<Catalog> {
        let conn = Connection::open_in_memory()?;
        init(&conn)?;
        Ok(Catalog { conn })
    }

    /// Run `f` in one transaction (a full sync writes thousands of rows).
    pub fn transaction<T>(&mut self, f: impl FnOnce(&Catalog) -> Result<T>) -> Result<T> {
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        match f(self) {
            Ok(v) => {
                self.conn.execute_batch("COMMIT")?;
                Ok(v)
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .prepare_cached("SELECT value FROM meta WHERE key = ?1")?
            .query_row([key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_meta(&self, key: &str, value: Option<&str>) -> Result<()> {
        match value {
            Some(v) => self
                .conn
                .prepare_cached(
                    "INSERT INTO meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                )?
                .execute([key, v])?,
            None => self
                .conn
                .prepare_cached("DELETE FROM meta WHERE key = ?1")?
                .execute([key])?,
        };
        Ok(())
    }

    /// Whether this catalog was made before the columns a search goes by and
    /// no full listing has filled them since: its items are all here, and
    /// none says yet whether it is a favourite, a screenshot, or where it
    /// was taken.
    pub fn details_pending(&self) -> Result<bool> {
        Ok(self.meta(DETAILS_PENDING_KEY)?.is_some())
    }

    /// A full listing was written: every item says what iCloud says of it.
    pub fn details_listed(&self) -> Result<()> {
        self.set_meta(DETAILS_PENDING_KEY, None)
    }

    /// Insert or refresh an asset from CloudKit, keeping local paths.
    pub fn upsert_asset(&self, a: &Asset) -> Result<()> {
        let m = &a.master;
        self.conn
            .prepare_cached(
                "INSERT INTO assets(id, master_id, filename, created, size, w, h, kind, is_live, deleted, change_tag,
                                orig_url, orig_type, thumb_url, medium_url, live_url, live_type, live_size,
                                favorite, subtype, duration_ms, title, caption, keywords, lat, lon)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18,
                    ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26)
             ON CONFLICT(id) DO UPDATE SET master_id = excluded.master_id, filename = excluded.filename,
               created = excluded.created, size = excluded.size, w = excluded.w, h = excluded.h,
               kind = excluded.kind, is_live = excluded.is_live, deleted = excluded.deleted,
               change_tag = excluded.change_tag, orig_url = excluded.orig_url, orig_type = excluded.orig_type,
               thumb_url = excluded.thumb_url, medium_url = excluded.medium_url,
               live_url = excluded.live_url, live_type = excluded.live_type, live_size = excluded.live_size,
               favorite = excluded.favorite, subtype = excluded.subtype,
               duration_ms = excluded.duration_ms,
               title = excluded.title, caption = excluded.caption, keywords = excluded.keywords,
               lat = excluded.lat, lon = excluded.lon",
            )?
            .execute(params![
                a.id,
                m.master_id,
                m.filename,
                a.created,
                m.size,
                m.width,
                m.height,
                m.kind.as_str(),
                a.is_live() as i64,
                a.deleted as i64,
                a.change_tag,
                url(&m.original),
                file_type(&m.original),
                url(&m.thumb),
                url(&m.medium),
                url(&m.live),
                file_type(&m.live),
                size(&m.live),
                a.details.favorite as i64,
                a.details.subtype,
                a.details.duration_ms,
                a.details.title,
                a.details.caption,
                keywords_text(&a.details),
                a.details.place.map(|p| p.0),
                a.details.place.map(|p| p.1),
            ])?;
        Ok(())
    }

    /// Apply the asset-side of a change whose master did not come with it.
    /// Returns false when the asset is unknown (the caller must look the master up).
    pub fn update_asset_part(&self, p: &AssetPart) -> Result<bool> {
        let n = self
            .conn
            .prepare_cached(
                "UPDATE assets SET master_id = ?2, created = ?3, deleted = ?4, change_tag = ?5, favorite = ?6,
                   subtype = ?7, duration_ms = ?8, title = ?9, caption = ?10, keywords = ?11, lat = ?12, lon = ?13
                 WHERE id = ?1",
            )?
            .execute(params![
                p.id,
                p.master_id,
                p.created,
                p.deleted as i64,
                p.change_tag,
                p.details.favorite as i64,
                p.details.subtype,
                p.details.duration_ms,
                p.details.title,
                p.details.caption,
                keywords_text(&p.details),
                p.details.place.map(|x| x.0),
                p.details.place.map(|x| x.1),
            ])?;
        Ok(n > 0)
    }

    /// Apply a master change (new URLs, renamed file) to every asset using it.
    pub fn update_master(&self, m: &MasterInfo) -> Result<usize> {
        Ok(self
            .conn
            .prepare_cached(
                "UPDATE assets SET filename = ?2, size = ?3, w = ?4, h = ?5, kind = ?6, is_live = ?7,
                   orig_url = ?8, orig_type = ?9, thumb_url = ?10, medium_url = ?11, live_url = ?12, live_type = ?13,
                   live_size = ?14
                 WHERE master_id = ?1",
            )?
            .execute(params![
                m.master_id,
                m.filename,
                m.size,
                m.width,
                m.height,
                m.kind.as_str(),
                m.live.is_some() as i64,
                url(&m.original),
                file_type(&m.original),
                url(&m.thumb),
                url(&m.medium),
                url(&m.live),
                file_type(&m.live),
                size(&m.live),
            ])?)
    }

    pub fn mark_deleted(&self, asset_id: &str, change_tag: Option<&str>) -> Result<()> {
        self.set_deleted(asset_id, change_tag, true)?;
        self.set_meta(&restored_key(asset_id), None)
    }

    /// Undo [`mark_deleted`](Self::mark_deleted) after a restore, and
    /// remember that it was restored ([`was_restored`](Self::was_restored)).
    pub fn mark_restored(&self, asset_id: &str, change_tag: Option<&str>) -> Result<()> {
        // First, so that a crash in between leaves it deleted, to restore
        // again. The value is when, for `forget_restored`.
        let now = icloud_session::time::now_secs().to_string();
        self.set_meta(&restored_key(asset_id), Some(&now))?;
        self.set_deleted(asset_id, change_tag, false)
    }

    /// Whether the asset was brought back from Recently Deleted here
    /// ([`mark_restored`](Self::mark_restored)) and not deleted here since:
    /// restoring it again is done already, not a mistake.
    pub fn was_restored(&self, asset_id: &str) -> Result<bool> {
        Ok(self.meta(&restored_key(asset_id))?.is_some())
    }

    /// Forget the restores ([`mark_restored`](Self::mark_restored)) made
    /// before `before` (Unix seconds) of assets the catalog has in the
    /// library, so the marks do not build up: long after its run, restoring
    /// such an item again is the plain "not deleted" error. Returns how many.
    pub fn forget_restored(&self, before: i64) -> Result<usize> {
        Ok(self.conn.execute(
            "DELETE FROM meta WHERE substr(key, 1, 9) = 'restored:' AND CAST(value AS INTEGER) < ?1
               AND substr(key, 10) IN (SELECT id FROM assets WHERE deleted = 0)",
            [before],
        )?)
    }

    fn set_deleted(&self, asset_id: &str, change_tag: Option<&str>, deleted: bool) -> Result<()> {
        self.conn
            .prepare_cached("UPDATE assets SET deleted = ?3, change_tag = COALESCE(?2, change_tag) WHERE id = ?1")?
            .execute(params![asset_id, change_tag, deleted as i64])?;
        Ok(())
    }

    /// A CloudKit tombstone: the record is gone for good. Downloaded files stay
    /// on disk; the catalog forgets the record. Returns the assets that left
    /// the library with it (none for an album, a relation, or an asset
    /// already deleted).
    pub fn apply_tombstone(&self, record_name: &str) -> Result<usize> {
        let left = self
            .conn
            .prepare_cached("UPDATE assets SET deleted = 1 WHERE (id = ?1 OR master_id = ?1) AND deleted = 0")?
            .execute([record_name])?;
        self.conn
            .prepare_cached("DELETE FROM albums WHERE id = ?1")?
            .execute([record_name])?;
        self.conn
            .prepare_cached("DELETE FROM album_assets WHERE album_id = ?1 OR relation_id = ?1")?
            .execute([record_name])?;
        Ok(left)
    }

    /// Whether the asset is in the library now (known and not deleted).
    pub fn is_visible(&self, id: &str) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM assets WHERE id = ?1 AND deleted = 0)")?
            .query_row([id], |r| r.get(0))?)
    }

    /// After a full listing: anything not seen is no longer in the library.
    pub fn mark_missing_deleted(&self, seen: &std::collections::HashSet<String>) -> Result<usize> {
        let mut gone = Vec::new();
        {
            let mut st = self.conn.prepare_cached("SELECT id FROM assets WHERE deleted = 0")?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let id = r.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?;
                if !seen.contains(id) {
                    gone.push(id.to_owned());
                }
            }
        }
        let mut n = 0;
        let mut upd = self
            .conn
            .prepare_cached("UPDATE assets SET deleted = 1 WHERE id = ?1")?;
        for id in &gone {
            n += upd.execute([id])?;
        }
        Ok(n)
    }

    pub fn upsert_album(&self, a: &Album) -> Result<()> {
        if a.deleted || a.is_folder {
            self.conn
                .prepare_cached("DELETE FROM albums WHERE id = ?1")?
                .execute([&a.id])?;
            self.conn
                .prepare_cached("DELETE FROM album_assets WHERE album_id = ?1")?
                .execute([&a.id])?;
            return Ok(());
        }
        self.conn
            .prepare_cached(
                "INSERT INTO albums(id, name, position) VALUES(?1, ?2, ?3)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, position = excluded.position",
            )?
            .execute(params![a.id, a.name, a.position])?;
        Ok(())
    }

    /// Replace the album list (full sync).
    pub fn replace_albums(&self, albums: &[Album]) -> Result<()> {
        self.conn.execute("DELETE FROM albums", [])?;
        for a in albums {
            self.upsert_album(a)?;
        }
        self.conn.execute(
            "DELETE FROM album_assets WHERE album_id NOT IN (SELECT id FROM albums)",
            [],
        )?;
        Ok(())
    }

    pub fn set_album_members(&self, album_id: &str, members: &[Relation]) -> Result<()> {
        self.conn
            .execute("DELETE FROM album_assets WHERE album_id = ?1", [album_id])?;
        for m in members {
            self.apply_relation(m)?;
        }
        Ok(())
    }

    pub fn apply_relation(&self, r: &Relation) -> Result<()> {
        let relation_id = (!r.id.is_empty()).then_some(r.id.as_str());
        if r.deleted {
            self.conn
                .prepare_cached("DELETE FROM album_assets WHERE album_id = ?1 AND asset_id = ?2")?
                .execute([&r.album_id, &r.asset_id])?;
        } else {
            self.conn
                .prepare_cached(
                    "INSERT INTO album_assets(album_id, asset_id, relation_id) VALUES(?1, ?2, ?3)
                     ON CONFLICT(album_id, asset_id) DO UPDATE SET relation_id = COALESCE(excluded.relation_id, relation_id)",
                )?
                .execute(params![r.album_id, r.asset_id, relation_id])?;
        }
        Ok(())
    }

    pub fn albums(&self) -> Result<Vec<AlbumRow>> {
        let mut st = self.conn.prepare_cached(
            "SELECT al.id, al.name, (SELECT COUNT(*) FROM album_assets aa JOIN assets a ON a.id = aa.asset_id
                                      WHERE aa.album_id = al.id AND a.deleted = 0)
             FROM albums al ORDER BY al.position, al.name COLLATE NOCASE",
        )?;
        let rows = st.query_map([], |r| {
            Ok(AlbumRow {
                id: r.get(0)?,
                name: r.get(1)?,
                count: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Records the Apple ID DSID that owns this catalog, clearing stale rows
    /// and sync state when the signed-in account changes or when an existing
    /// legacy catalog has unowned cached records without an account marker.
    /// Returns `true` if prior catalog state was cleared.
    pub fn switch_account(&mut self, dsid: &str) -> Result<bool> {
        if dsid.is_empty() {
            return Ok(false);
        }
        match self.meta(ACCOUNT_DSID_KEY)? {
            Some(existing) if existing == dsid => Ok(false),
            None => {
                let tx = self.conn.transaction()?;
                let had_unowned: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM assets)
                         OR EXISTS(SELECT 1 FROM albums)
                         OR EXISTS(SELECT 1 FROM album_assets)
                         OR EXISTS(SELECT 1 FROM meta WHERE key IN (?1, ?2, ?3) OR substr(key, 1, 9) = 'restored:')",
                    [SYNC_TOKEN_KEY, LAST_SYNC_KEY, DETAILS_PENDING_KEY],
                    |r| r.get(0),
                )?;
                if had_unowned {
                    tx.execute("DELETE FROM album_assets", [])?;
                    tx.execute("DELETE FROM albums", [])?;
                    tx.execute("DELETE FROM assets", [])?;
                    tx.execute(
                        "DELETE FROM meta WHERE key IN (?1, ?2, ?3) OR substr(key, 1, 9) = 'restored:'",
                        [SYNC_TOKEN_KEY, LAST_SYNC_KEY, DETAILS_PENDING_KEY],
                    )?;
                }
                tx.execute(
                    "INSERT INTO meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    [ACCOUNT_DSID_KEY, dsid],
                )?;
                tx.commit()?;
                Ok(had_unowned)
            }
            Some(_) => {
                let tx = self.conn.transaction()?;
                tx.execute("DELETE FROM album_assets", [])?;
                tx.execute("DELETE FROM albums", [])?;
                tx.execute("DELETE FROM assets", [])?;
                tx.execute(
                    "DELETE FROM meta WHERE key IN (?1, ?2, ?3) OR substr(key, 1, 9) = 'restored:'",
                    [SYNC_TOKEN_KEY, LAST_SYNC_KEY, DETAILS_PENDING_KEY],
                )?;
                tx.execute(
                    "INSERT INTO meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    [ACCOUNT_DSID_KEY, dsid],
                )?;
                tx.commit()?;
                Ok(true)
            }
        }
    }

    /// Visible assets, newest first; `album` narrows to one album.
    pub fn assets(&self, album: Option<&str>) -> Result<Vec<Row>> {
        const ALL: &str = concat!(
            "SELECT ",
            row_columns!(),
            " FROM assets WHERE deleted = 0 ORDER BY created DESC, id"
        );
        const IN_ALBUM: &str = concat!(
            "SELECT ",
            row_columns!(),
            " FROM assets WHERE deleted = 0 AND id IN (SELECT asset_id FROM album_assets WHERE album_id = ?1) \
             ORDER BY created DESC, id"
        );
        self.visible(ALL, IN_ALBUM, album, row)
    }

    /// [`assets`](Self::assets) with only what the photo grid shows: no
    /// download URLs (four long strings a row), no paths it does not use.
    pub fn grid_assets(&self, album: Option<&str>) -> Result<Vec<GridRow>> {
        const ALL: &str = "SELECT id, created, thumb_path, kind, is_live, filename \
            FROM assets WHERE deleted = 0 ORDER BY created DESC, id";
        const IN_ALBUM: &str = "SELECT id, created, thumb_path, kind, is_live, filename \
            FROM assets WHERE deleted = 0 AND id IN (SELECT asset_id FROM album_assets WHERE album_id = ?1) \
            ORDER BY created DESC, id";
        self.visible(ALL, IN_ALBUM, album, |r| {
            Ok(GridRow {
                id: r.get(0)?,
                created: r.get(1)?,
                thumb_path: r.get::<_, Option<String>>(2)?.map(PathBuf::from),
                kind: Kind::parse(r.get_ref(3)?.as_str()?),
                is_live: r.get::<_, i64>(4)? != 0,
                filename: r.get(5)?,
            })
        })
    }

    /// Visible assets, newest first, of one album or of all.
    fn visible<T>(
        &self,
        all_sql: &str,
        album_sql: &str,
        album: Option<&str>,
        map: impl FnMut(&rusqlite::Row) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        let mut st = self
            .conn
            .prepare_cached(if album.is_some() { album_sql } else { all_sql })?;
        let rows = st.query_map(rusqlite::params_from_iter(album), map)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The visible assets `find` asks for, newest first, as far as SQL tells
    /// (album, dates, kind, favourite, a place at all), then those `keep`
    /// lets through (words, distance), at most `limit` of them.
    pub fn search(&self, find: &Find, mut keep: impl FnMut(&Row) -> bool, limit: usize) -> Result<Vec<Row>> {
        let mut sql = format!("SELECT {ROW_COLUMNS} FROM assets WHERE deleted = 0");
        let mut values: Vec<rusqlite::types::Value> = Vec::new();
        let mut and = |condition: &str, value: Option<rusqlite::types::Value>| {
            values.extend(value);
            sql.push_str(" AND ");
            sql.push_str(&condition.replace("?", &format!("?{}", values.len())));
        };
        if let Some(album) = &find.album {
            and(
                "id IN (SELECT asset_id FROM album_assets WHERE album_id = ?)",
                Some(album.clone().into()),
            );
        }
        if let Some(since) = find.since {
            and("created >= ?", Some(since.into()));
        }
        if let Some(before) = find.before {
            and("created < ?", Some(before.into()));
        }
        if let Some(kind) = find.kind {
            and(&kind.sql(), None);
        }
        if find.favorite {
            and("favorite = 1", None);
        }
        if find.placed {
            and("lat IS NOT NULL AND lon IS NOT NULL", None);
        }
        sql.push_str(" ORDER BY created DESC, id");
        let mut st = self.conn.prepare(&sql)?;
        let mut rows = st.query(rusqlite::params_from_iter(values))?;
        let mut out = Vec::new();
        while out.len() < limit
            && let Some(r) = rows.next()?
        {
            let r = row(r)?;
            if keep(&r) {
                out.push(r);
            }
        }
        Ok(out)
    }

    pub fn asset(&self, id: &str) -> Result<Option<Row>> {
        const SQL: &str = concat!("SELECT ", row_columns!(), " FROM assets WHERE id = ?1");
        Ok(self.conn.prepare_cached(SQL)?.query_row([id], row).optional()?)
    }

    /// The albums an asset is in: (id, name), in sidebar order.
    pub fn albums_of(&self, asset_id: &str) -> Result<Vec<(String, String)>> {
        let mut st = self.conn.prepare_cached(
            "SELECT al.id, al.name FROM albums al JOIN album_assets aa ON aa.album_id = al.id
             WHERE aa.asset_id = ?1 ORDER BY al.position, al.name COLLATE NOCASE",
        )?;
        Ok(st
            .query_map([asset_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn count(&self) -> Result<i64> {
        Ok(self
            .conn
            .prepare_cached("SELECT COUNT(*) FROM assets WHERE deleted = 0")?
            .query_row([], |r| r.get(0))?)
    }

    /// Assets with no downloaded original, or a Live Photo with no
    /// downloaded video ("download all" mode). A recorded file that is no
    /// longer on disk (deleted by hand, or moved by a library move killed
    /// part-way) counts as not downloaded.
    pub fn missing_originals(&self) -> Result<Vec<String>> {
        let mut st = self.conn.prepare(
            "SELECT id, orig_url IS NOT NULL, local_path, live_url IS NOT NULL, live_path FROM assets
             WHERE deleted = 0 AND (orig_url IS NOT NULL OR live_url IS NOT NULL)
             ORDER BY created DESC",
        )?;
        let gone = |has: bool, path: Option<String>| has && path.is_none_or(|p| !Path::new(&p).exists());
        let rows = st.query_map([], |r| {
            let missing = gone(r.get(1)?, r.get(2)?) || gone(r.get(3)?, r.get(4)?);
            missing.then(|| r.get::<_, String>(0)).transpose()
        })?;
        Ok(rows.filter_map(|r| r.transpose()).collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_path(&self, id: &str, which: PathKind, path: Option<&Path>) -> Result<()> {
        let sql = match which {
            PathKind::Original => "UPDATE assets SET local_path = ?2 WHERE id = ?1",
            PathKind::Live => "UPDATE assets SET live_path = ?2 WHERE id = ?1",
            PathKind::Thumb => "UPDATE assets SET thumb_path = ?2 WHERE id = ?1",
            PathKind::Medium => "UPDATE assets SET medium_path = ?2 WHERE id = ?1",
        };
        let p = path.map(|p| p.to_string_lossy());
        self.conn.prepare_cached(sql)?.execute(params![id, p])?;
        Ok(())
    }

    /// Cached thumb/medium files of assets no longer in the library:
    /// (asset id, thumb, medium).
    pub fn cached_renditions_of_removed(&self) -> Result<Vec<CachedRenditions>> {
        let mut st = self.conn.prepare(
            "SELECT id, thumb_path, medium_path FROM assets
             WHERE deleted = 1 AND (thumb_path IS NOT NULL OR medium_path IS NOT NULL)",
        )?;
        let rows = st.query_map([], |r| {
            let path = |i: usize| r.get::<_, Option<String>>(i).map(|p| p.map(PathBuf::from));
            Ok((r.get(0)?, path(1)?, path(2)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A medium JPEG was evicted from the cache.
    pub fn forget_medium(&self, path: &Path) -> Result<()> {
        self.conn
            .prepare_cached("UPDATE assets SET medium_path = NULL WHERE medium_path = ?1")?
            .execute([path.to_string_lossy()])?;
        Ok(())
    }

    /// Clear cached thumb/medium paths and evicted medium files in one transaction.
    pub fn clear_cached_paths(&self, cleared: &[(String, PathKind)], evicted_medium: &[PathBuf]) -> Result<()> {
        if cleared.is_empty() && evicted_medium.is_empty() {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        for (id, kind) in cleared {
            self.set_path(id, *kind, None)?;
        }
        for path in evicted_medium {
            self.forget_medium(path)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// A file or folder of downloaded originals moved from `from` to `to`:
    /// point every original and Live Photo video at or under `from` there.
    /// Returns the paths changed.
    pub fn move_paths(&self, from: &Path, to: &Path) -> Result<usize> {
        let from = from.to_string_lossy();
        let under = format!("{from}/");
        let ceiling = format!("{from}0");
        let to = to.to_string_lossy();
        let mut n = 0;
        for col in ["local_path", "live_path"] {
            n += self
                .conn
                .prepare_cached(&format!(
                    "UPDATE assets SET {col} = ?4 || substr({col}, length(?1) + 1)
                     WHERE {col} = ?1 OR ({col} >= ?2 AND {col} < ?3)"
                ))?
                .execute(params![from, under, ceiling, to])?;
        }
        Ok(n)
    }

    /// The originals and Live Photo videos recorded under the folder `dir`,
    /// each with its size as iCloud reports it (0 when not known).
    pub fn paths_under(&self, dir: &Path) -> Result<Vec<(PathBuf, i64)>> {
        let base = dir.to_string_lossy();
        let under = format!("{base}/");
        let ceiling = format!("{base}0");
        let mut st = self.conn.prepare(
            "SELECT local_path, size FROM assets WHERE local_path >= ?1 AND local_path < ?2
             UNION ALL SELECT live_path, live_size FROM assets WHERE live_path >= ?1 AND live_path < ?2",
        )?;
        let rows = st.query_map(params![under, ceiling], |r| {
            Ok((PathBuf::from(r.get::<_, String>(0)?), r.get(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Is `path` already the original of an asset other than `id`?
    /// Two indexed lookups (one per partial index), not a scan.
    pub fn path_taken(&self, path: &Path, id: &str) -> Result<bool> {
        let p = path.to_string_lossy();
        Ok(self
            .conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM assets WHERE local_path = ?1 AND id != ?2)
                     OR EXISTS(SELECT 1 FROM assets WHERE live_path = ?1 AND id != ?2)",
            )?
            .query_row(params![p, id], |r| r.get(0))?)
    }

    /// The query plan SQLite picks for a statement (tests check the indexes are used).
    #[doc(hidden)]
    pub fn explain(&self, sql: &str) -> Result<String> {
        let mut st = self.conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
        let nulls = vec![rusqlite::types::Null; st.parameter_count()];
        let lines = st
            .query_map(rusqlite::params_from_iter(nulls), |r| r.get::<_, String>(3))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(lines.join("\n"))
    }
}

/// The `meta` key [`Catalog::mark_restored`] sets for an asset.
fn restored_key(asset_id: &str) -> String {
    format!("restored:{asset_id}")
}

type CachedRenditions = (String, Option<PathBuf>, Option<PathBuf>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    Original,
    Live,
    Thumb,
    Medium,
}

fn url(r: &Option<Resource>) -> Option<&str> {
    r.as_ref().map(|r| r.url.as_str())
}

fn size(r: &Option<Resource>) -> i64 {
    r.as_ref().map_or(0, |r| r.size)
}

fn file_type(r: &Option<Resource>) -> Option<&str> {
    r.as_ref().and_then(|r| r.file_type.as_deref())
}
