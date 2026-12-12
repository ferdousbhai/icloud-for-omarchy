//! What the last sync left in step: one row per file or folder that is the
//! same here and in iCloud, with both sides as they were then. A later
//! difference from the row is a change; a side with no row is new. Kept in
//! SQLite under the state folder, with the last listing of iCloud Drive (so
//! unchanged folders are not listed again) and a few settings.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

use crate::local::Entry;
use crate::remote::{Kind, Node};

/// One item in step on both sides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The item in iCloud when last in step.
    pub node: Node,
    /// Its path under the local folder.
    pub path: String,
    /// The local file or folder when last in step.
    pub local: Entry,
}

pub struct State {
    db: Connection,
}

/// An item in iCloud that is left alone until it changes there (a package,
/// say).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ignored {
    pub id: String,
    /// The etag it had when it was set aside.
    pub etag: String,
    pub path: String,
    pub reason: String,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS items (
  id TEXT PRIMARY KEY, docwsid TEXT NOT NULL, zone TEXT NOT NULL, parent TEXT NOT NULL,
  name TEXT NOT NULL, is_dir INTEGER NOT NULL, etag TEXT NOT NULL, size INTEGER NOT NULL,
  mtime_ms INTEGER NOT NULL, path TEXT NOT NULL UNIQUE,
  l_size INTEGER NOT NULL, l_mtime_ns INTEGER NOT NULL, l_ino INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS remote_cache (
  id TEXT PRIMARY KEY, docwsid TEXT NOT NULL, zone TEXT NOT NULL, parent TEXT NOT NULL,
  name TEXT NOT NULL, kind INTEGER NOT NULL, etag TEXT NOT NULL, size INTEGER NOT NULL,
  mtime_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS ignored (id TEXT PRIMARY KEY, etag TEXT NOT NULL, path TEXT NOT NULL, reason TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS not_synced (path TEXT NOT NULL, reason TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS pending_moves (id TEXT PRIMARY KEY, dest TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS sending (
  path TEXT PRIMARY KEY, id TEXT NOT NULL, is_dir INTEGER NOT NULL, l_size INTEGER NOT NULL, l_mtime_ns INTEGER NOT NULL,
  l_ino INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS placed (
  id TEXT PRIMARY KEY, docwsid TEXT NOT NULL, zone TEXT NOT NULL, parent TEXT NOT NULL,
  name TEXT NOT NULL, is_dir INTEGER NOT NULL, etag TEXT NOT NULL, size INTEGER NOT NULL,
  mtime_ms INTEGER NOT NULL, path TEXT NOT NULL,
  l_size INTEGER NOT NULL, l_mtime_ns INTEGER NOT NULL, l_ino INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
";

fn kind_code(kind: Kind) -> i64 {
    match kind {
        Kind::File => 0,
        Kind::Folder => 1,
        Kind::AppLibrary => 2,
    }
}

fn kind_of(code: i64) -> Kind {
    match code {
        0 => Kind::File,
        1 => Kind::Folder,
        _ => Kind::AppLibrary,
    }
}

/// `path` itself or anything below it.
pub fn is_under(path: &str, prefix: &str) -> bool {
    path == prefix || (path.len() > prefix.len() && path.starts_with(prefix) && path.as_bytes()[prefix.len()] == b'/')
}

impl State {
    pub fn open(dir: &Path) -> rusqlite::Result<State> {
        std::fs::create_dir_all(dir).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        let db = Connection::open(dir.join("state.db"))?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.execute_batch(SCHEMA)?;
        db.set_prepared_statement_cache_capacity(32);
        Ok(State { db })
    }

    #[cfg(test)]
    pub fn in_memory() -> State {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(SCHEMA).unwrap();
        db.set_prepared_statement_cache_capacity(32);
        State { db }
    }

    /// Every row, parents before children.
    pub fn rows(&self) -> rusqlite::Result<Vec<Row>> {
        let mut rows = self.select_sql(
            "SELECT id, docwsid, zone, parent, name, is_dir, etag, size, mtime_ms, path, l_size, l_mtime_ns, l_ino FROM items",
            [],
        )?;
        rows.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(rows)
    }

    pub fn row_at(&self, path: &str) -> rusqlite::Result<Option<Row>> {
        Ok(self
            .select_sql(
                "SELECT id, docwsid, zone, parent, name, is_dir, etag, size, mtime_ms, path, l_size, l_mtime_ns, l_ino FROM items WHERE path = ?1",
                [path],
            )?
            .pop())
    }

    pub fn row(&self, id: &str) -> rusqlite::Result<Option<Row>> {
        Ok(self
            .select_sql(
                "SELECT id, docwsid, zone, parent, name, is_dir, etag, size, mtime_ms, path, l_size, l_mtime_ns, l_ino FROM items WHERE id = ?1",
                [id],
            )?
            .pop())
    }

    fn select_sql(&self, sql: &str, params: impl rusqlite::Params) -> rusqlite::Result<Vec<Row>> {
        let mut stmt = self.db.prepare_cached(sql)?;
        stmt.query_map(params, |r| {
            let is_dir = r.get::<_, i64>(5)? != 0;
            Ok(Row {
                node: Node {
                    id: r.get(0)?,
                    docwsid: r.get(1)?,
                    zone: r.get(2)?,
                    parent: r.get(3)?,
                    name: r.get(4)?,
                    kind: if is_dir { Kind::Folder } else { Kind::File },
                    etag: r.get(6)?,
                    size: r.get::<_, i64>(7)? as u64,
                    mtime_ms: r.get(8)?,
                },
                path: r.get(9)?,
                local: Entry {
                    is_dir,
                    size: r.get::<_, i64>(10)? as u64,
                    mtime_ns: r.get(11)?,
                    ino: r.get::<_, i64>(12)? as u64,
                },
            })
        })?
        .collect()
    }

    /// Records an item as in step. A row that held the path for another id
    /// (the file was replaced by a new one in iCloud) gives way.
    pub fn put(&self, row: &Row) -> rusqlite::Result<()> {
        self.insert_items(row)?;
        crate::crash::point("state.put");
        Ok(())
    }

    /// Notes what a file or folder about to be put in place here will be
    /// recorded as, so that if the run stops before that, the next finds it
    /// (by its inode) wherever it has been moved since, and records it.
    pub fn set_placed(&self, row: &Row) -> rusqlite::Result<()> {
        self.insert_sql(
            "INSERT OR REPLACE INTO placed VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            row,
        )?;
        crate::crash::point("state.set_placed");
        Ok(())
    }

    /// Notes that what is at `path` here is being sent to iCloud, as new or
    /// (with `id`) as that item's content: if the run stops before
    /// recording it, the next finds what iCloud made of it rather than
    /// sending it again or keeping it twice.
    pub fn set_sending(&self, path: &str, id: &str, local: &Entry) -> rusqlite::Result<()> {
        self.db
            .prepare_cached("INSERT OR REPLACE INTO sending VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?
            .execute(params![
                path,
                id,
                local.is_dir as i64,
                local.size as i64,
                local.mtime_ns,
                local.ino as i64
            ])?;
        crate::crash::point("state.set_sending");
        Ok(())
    }

    /// `(path, id or empty, what was sent)`.
    pub fn sending(&self) -> rusqlite::Result<Vec<(String, String, Entry)>> {
        let mut stmt = self
            .db
            .prepare_cached("SELECT path, id, is_dir, l_size, l_mtime_ns, l_ino FROM sending")?;
        stmt.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                Entry {
                    is_dir: r.get::<_, i64>(2)? != 0,
                    size: r.get::<_, i64>(3)? as u64,
                    mtime_ns: r.get(4)?,
                    ino: r.get::<_, i64>(5)? as u64,
                },
            ))
        })?
        .collect()
    }

    pub fn clear_sending(&self, path: &str) -> rusqlite::Result<()> {
        self.db
            .prepare_cached("DELETE FROM sending WHERE path = ?1")?
            .execute([path])?;
        crate::crash::point("state.clear_sending");
        Ok(())
    }

    pub fn placed(&self) -> rusqlite::Result<Vec<Row>> {
        self.select_sql(
            "SELECT id, docwsid, zone, parent, name, is_dir, etag, size, mtime_ms, path, l_size, l_mtime_ns, l_ino FROM placed",
            [],
        )
    }

    pub fn clear_placed(&self, id: &str) -> rusqlite::Result<()> {
        self.db
            .prepare_cached("DELETE FROM placed WHERE id = ?1")?
            .execute([id])?;
        crate::crash::point("state.clear_placed");
        Ok(())
    }

    fn insert_items(&self, row: &Row) -> rusqlite::Result<()> {
        self.insert_sql(
            "INSERT OR REPLACE INTO items VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            row,
        )
    }

    /// One statement: REPLACE drops whichever row holds the id or, by the
    /// path's UNIQUE, the path.
    fn insert_sql(&self, sql: &str, row: &Row) -> rusqlite::Result<()> {
        self.db.prepare_cached(sql)?.execute(params![
            row.node.id,
            row.node.docwsid,
            row.node.zone,
            row.node.parent,
            row.node.name,
            row.local.is_dir as i64,
            row.node.etag,
            row.node.size as i64,
            row.node.mtime_ms,
            row.path,
            row.local.size as i64,
            row.local.mtime_ns,
            row.local.ino as i64,
        ])?;
        Ok(())
    }

    /// Drops one row (its children keep theirs).
    pub fn forget(&self, id: &str) -> rusqlite::Result<()> {
        self.db
            .prepare_cached("DELETE FROM items WHERE id = ?1")?
            .execute([id])?;
        crate::crash::point("state.forget");
        Ok(())
    }

    /// Drops the row at `path` and every row below it.
    pub fn forget_under(&self, path: &str) -> rusqlite::Result<()> {
        self.db
            .prepare_cached("DELETE FROM items WHERE (path = ?1 OR (path >= ?1 || '/' AND path < ?1 || '0'))")?
            .execute([path])?;
        crate::crash::point("state.forget_under");
        Ok(())
    }

    /// After a move: the rows at and below `from` now live at and below
    /// `moved.path`, and the item moved is recorded as `moved`, in one
    /// transaction (so no row is ever at its new path with what it was in
    /// iCloud before the move, which would list the wrong folder for it).
    pub fn move_paths(&self, from: &str, moved: &Row) -> rusqlite::Result<()> {
        let to = moved.path.as_str();
        let tx = self.db.unchecked_transaction()?;
        // Query only the moving subtree using the UNIQUE index on `items(path)`.
        let rows_moved: Vec<(String, String)> = {
            let mut stmt = tx.prepare_cached(
                "SELECT id, path FROM items WHERE (path = ?1 OR (path >= ?1 || '/' AND path < ?1 || '0'))",
            )?;
            let mut rows = stmt.query([from])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                let id: String = r.get(0)?;
                let old_path = r.get_ref(1)?.as_str()?;
                out.push((id, format!("{to}{}", &old_path[from.len()..])));
            }
            out
        };
        // A stale row still claiming the destination gives way, with what
        // is below it, and so does any other on a path the move takes;
        // others below the destination (moved there already) stay.
        let holder = tx
            .prepare_cached(
                "SELECT 1 FROM items WHERE path = ?1 \
                 AND NOT (path = ?2 OR (path >= ?2 || '/' AND path < ?2 || '0')) LIMIT 1",
            )?
            .query_row(params![to, from], |_| Ok(()))
            .optional()?
            .is_some();
        if holder {
            tx.prepare_cached(
                "DELETE FROM items WHERE (path = ?1 OR (path >= ?1 || '/' AND path < ?1 || '0')) \
                 AND NOT (path = ?2 OR (path >= ?2 || '/' AND path < ?2 || '0'))",
            )?
            .execute(params![to, from])?;
        } else {
            let mut del = tx.prepare_cached(
                "DELETE FROM items WHERE path = ?1 \
                 AND NOT (path = ?2 OR (path >= ?2 || '/' AND path < ?2 || '0'))",
            )?;
            for (_, path) in &rows_moved {
                del.execute(params![path, from])?;
            }
        }
        // Each out of the way first (a path no file can have), so none
        // takes a path another moving row still holds: a folder moved into
        // a new folder of its own name has a row below it at its new path.
        {
            let mut park = tx.prepare_cached("UPDATE items SET path = char(0) || id WHERE id = ?1")?;
            for (id, _) in &rows_moved {
                park.execute([id])?;
            }
        }
        {
            let mut place = tx.prepare_cached("UPDATE items SET path = ?1 WHERE id = ?2")?;
            for (id, path) in &rows_moved {
                place.execute(params![path, id])?;
            }
        }
        self.insert_items(moved)?;
        tx.commit()?;
        crate::crash::point("state.move_paths");
        Ok(())
    }

    pub fn meta(&self, key: &str) -> rusqlite::Result<Option<String>> {
        self.db
            .prepare_cached("SELECT value FROM meta WHERE key = ?1")?
            .query_row([key], |r| r.get(0))
            .optional()
    }

    pub fn set_meta(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.db
            .prepare_cached("INSERT OR REPLACE INTO meta VALUES (?1, ?2)")?
            .execute(params![key, value])?;
        crate::crash::point("state.set_meta");
        Ok(())
    }

    pub fn clear_meta(&self, key: &str) -> rusqlite::Result<()> {
        self.db
            .prepare_cached("DELETE FROM meta WHERE key = ?1")?
            .execute([key])?;
        Ok(())
    }

    /// All `meta` keys starting with `prefix` (loaded in one query).
    pub fn meta_keys_with_prefix(&self, prefix: &str) -> rusqlite::Result<std::collections::HashSet<String>> {
        let mut stmt = self
            .db
            .prepare_cached("SELECT key FROM meta WHERE substr(key, 1, length(?1)) = ?1")?;
        stmt.query_map([prefix], |r| r.get(0))?.collect()
    }

    /// The last listing of iCloud Drive, every node below the top folder.
    pub fn cached_remote(&self) -> rusqlite::Result<Vec<Node>> {
        let mut stmt = self
            .db
            .prepare("SELECT id, docwsid, zone, parent, name, kind, etag, size, mtime_ms FROM remote_cache")?;
        stmt.query_map([], |r| {
            Ok(Node {
                id: r.get(0)?,
                docwsid: r.get(1)?,
                zone: r.get(2)?,
                parent: r.get(3)?,
                name: r.get(4)?,
                kind: kind_of(r.get(5)?),
                etag: r.get(6)?,
                size: r.get::<_, i64>(7)? as u64,
                mtime_ms: r.get(8)?,
            })
        })?
        .collect()
    }

    pub fn store_remote(&mut self, nodes: &[Node]) -> rusqlite::Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM remote_cache", [])?;
        {
            let mut stmt =
                tx.prepare("INSERT OR REPLACE INTO remote_cache VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)")?;
            for n in nodes {
                stmt.execute(params![
                    n.id,
                    n.docwsid,
                    n.zone,
                    n.parent,
                    n.name,
                    kind_code(n.kind),
                    n.etag,
                    n.size as i64,
                    n.mtime_ms
                ])?;
            }
        }
        tx.commit()?;
        crate::crash::point("state.store_remote");
        Ok(())
    }

    /// The items in iCloud that are left alone until they change there, by
    /// path.
    pub fn ignored(&self) -> rusqlite::Result<Vec<Ignored>> {
        let mut stmt = self
            .db
            .prepare("SELECT id, etag, path, reason FROM ignored ORDER BY path")?;
        stmt.query_map([], |r| {
            Ok(Ignored {
                id: r.get(0)?,
                etag: r.get(1)?,
                path: r.get(2)?,
                reason: r.get(3)?,
            })
        })?
        .collect()
    }

    /// Stops ignoring every item whose id `keep` does not want (it is gone
    /// from iCloud).
    pub fn keep_ignored(&self, keep: impl Fn(&str) -> bool) -> rusqlite::Result<()> {
        for item in self.ignored()? {
            if !keep(&item.id) {
                self.db.execute("DELETE FROM ignored WHERE id = ?1", [&item.id])?;
                crate::crash::point("state.keep_ignored");
            }
        }
        Ok(())
    }

    /// `(path, reason)` of everything the last sync left out, for `status`.
    pub fn not_synced(&self) -> rusqlite::Result<Vec<(String, String)>> {
        let mut stmt = self.db.prepare("SELECT path, reason FROM not_synced ORDER BY path")?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
    }

    pub fn set_not_synced(&mut self, items: &[(String, String)]) -> rusqlite::Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM not_synced", [])?;
        for (path, reason) in items {
            tx.execute("INSERT INTO not_synced VALUES (?1, ?2)", params![path, reason])?;
        }
        tx.commit()?;
        crate::crash::point("state.set_not_synced");
        Ok(())
    }

    /// Notes that the item is being moved in iCloud to the local path
    /// `dest`: a move there takes two requests (the folder, then the name),
    /// and a run can stop between them.
    pub fn set_pending_move(&self, id: &str, dest: &str) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO pending_moves VALUES (?1, ?2)",
            params![id, dest],
        )?;
        crate::crash::point("state.set_pending_move");
        Ok(())
    }

    pub fn clear_pending_move(&self, id: &str) -> rusqlite::Result<()> {
        self.db.execute("DELETE FROM pending_moves WHERE id = ?1", [id])?;
        crate::crash::point("state.clear_pending_move");
        Ok(())
    }

    /// Item id to the local path its move in iCloud was heading for, for
    /// the moves not finished (those of items no longer in step are dropped).
    pub fn pending_moves(&self) -> rusqlite::Result<std::collections::HashMap<String, String>> {
        self.db
            .execute("DELETE FROM pending_moves WHERE id NOT IN (SELECT id FROM items)", [])?;
        let mut stmt = self.db.prepare("SELECT id, dest FROM pending_moves")?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
    }

    pub fn ignore(&self, node: &Node, path: &str, reason: &str) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO ignored VALUES (?1, ?2, ?3, ?4)",
            params![node.id, node.etag, path, reason],
        )?;
        crate::crash::point("state.ignore");
        Ok(())
    }

    pub fn count(&self) -> rusqlite::Result<(usize, usize)> {
        let files: i64 = self
            .db
            .query_row("SELECT count(*) FROM items WHERE is_dir = 0", [], |r| r.get(0))?;
        let folders: i64 = self
            .db
            .query_row("SELECT count(*) FROM items WHERE is_dir = 1", [], |r| r.get(0))?;
        Ok((files as usize, folders as usize))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, path: &str, is_dir: bool) -> Row {
        Row {
            node: Node {
                id: id.into(),
                docwsid: id.into(),
                zone: "z".into(),
                parent: "p".into(),
                name: path.rsplit('/').next().unwrap().into(),
                kind: if is_dir { Kind::Folder } else { Kind::File },
                etag: "e".into(),
                size: 1,
                mtime_ms: 2,
            },
            path: path.into(),
            local: Entry {
                is_dir,
                size: 1,
                mtime_ns: 3,
                ino: 4,
            },
        }
    }

    #[test]
    fn rows_round_trip_and_sort_parents_first() {
        let state = State::in_memory();
        state.put(&row("2", "a/b.txt", false)).unwrap();
        state.put(&row("1", "a", true)).unwrap();
        let rows = state.rows().unwrap();
        assert_eq!(rows, [row("1", "a", true), row("2", "a/b.txt", false)]);
    }

    #[test]
    fn a_move_takes_everything_below_and_nothing_beside() {
        let state = State::in_memory();
        for (id, path, dir) in [("1", "a", true), ("2", "a/b.txt", false), ("3", "ab.txt", false)] {
            state.put(&row(id, path, dir)).unwrap();
        }
        state.move_paths("a", &row("1", "z/y", true)).unwrap();
        let paths: Vec<_> = state.rows().unwrap().into_iter().map(|r| r.path).collect();
        assert_eq!(paths, ["ab.txt", "z/y", "z/y/b.txt"]);
        state.forget_under("z/y").unwrap();
        assert_eq!(state.rows().unwrap().len(), 1);
    }

    #[test]
    fn a_move_up_into_the_parent_replaces_what_the_parent_held() {
        let state = State::in_memory();
        for (id, path, dir) in [
            ("1", "a", true),
            ("2", "a/b", true),
            ("3", "a/b/b", false),
            ("4", "a/other.txt", false),
            ("5", "a%", false),
        ] {
            state.put(&row(id, path, dir)).unwrap();
        }
        state.move_paths("a/b", &row("2", "a", true)).unwrap();
        let rows: Vec<_> = state.rows().unwrap().into_iter().map(|r| (r.node.id, r.path)).collect();
        let want = [("2", "a"), ("5", "a%"), ("3", "a/b")].map(|(id, path)| (id.to_string(), path.to_string()));
        assert_eq!(rows, want);
        state.forget_under("a").unwrap();
        let paths: Vec<_> = state.rows().unwrap().into_iter().map(|r| r.path).collect();
        assert_eq!(paths, ["a%"]);
    }

    #[test]
    fn ignored_items_and_the_not_synced_list_round_trip() {
        let mut state = State::in_memory();
        state
            .ignore(&row("1", "b.pages", false).node, "b.pages", "a package")
            .unwrap();
        state
            .ignore(&row("2", "a.pages", false).node, "a.pages", "a package")
            .unwrap();
        state.keep_ignored(|id| id == "2").unwrap();
        let left: Vec<_> = state.ignored().unwrap().into_iter().map(|i| (i.id, i.path)).collect();
        assert_eq!(left, [("2".to_string(), "a.pages".to_string())]);
        let items = [("link".to_string(), "it is a link".to_string())];
        state.set_not_synced(&items).unwrap();
        state.set_not_synced(&items).unwrap();
        assert_eq!(state.not_synced().unwrap(), items);
    }

    #[test]
    fn a_pending_move_is_kept_until_cleared_or_its_item_is_forgotten() {
        let state = State::in_memory();
        state.put(&row("1", "a.txt", false)).unwrap();
        state.put(&row("2", "b.txt", false)).unwrap();
        state.set_pending_move("1", "Docs/a2.txt").unwrap();
        state.set_pending_move("2", "Docs/b2.txt").unwrap();
        assert_eq!(state.pending_moves().unwrap().len(), 2);
        state.clear_pending_move("1").unwrap();
        state.forget("2").unwrap();
        assert!(state.pending_moves().unwrap().is_empty());
    }

    #[test]
    fn a_move_onto_a_path_keeps_what_was_moved_below_it_already() {
        let state = State::in_memory();
        for (id, path, dir) in [("1", "r/r", true), ("2", "r/r/a.txt", false), ("3", "s", true)] {
            state.put(&row(id, path, dir)).unwrap();
        }
        state.move_paths("s", &row("3", "r", true)).unwrap();
        let rows: Vec<_> = state.rows().unwrap().into_iter().map(|r| (r.node.id, r.path)).collect();
        let want = [("3", "r"), ("1", "r/r"), ("2", "r/r/a.txt")].map(|(id, path)| (id.to_string(), path.to_string()));
        assert_eq!(rows, want);
    }

    #[test]
    fn a_move_into_a_folder_of_its_own_name_below_it_keeps_every_row() {
        let state = State::in_memory();
        for (id, path, dir) in [("1", "r", true), ("2", "r/r", true), ("3", "r/r/a.txt", false)] {
            state.put(&row(id, path, dir)).unwrap();
        }
        state.move_paths("r", &row("1", "r/r", true)).unwrap();
        let rows: Vec<_> = state.rows().unwrap().into_iter().map(|r| (r.node.id, r.path)).collect();
        let want =
            [("1", "r/r"), ("2", "r/r/r"), ("3", "r/r/r/a.txt")].map(|(id, path)| (id.to_string(), path.to_string()));
        assert_eq!(rows, want);
    }

    #[test]
    fn a_new_id_at_a_path_replaces_the_old_row() {
        let state = State::in_memory();
        state.put(&row("1", "a.txt", false)).unwrap();
        state.put(&row("2", "a.txt", false)).unwrap();
        assert_eq!(state.rows().unwrap(), [row("2", "a.txt", false)]);
    }

    #[test]
    fn a_move_without_a_destination_holder_replaces_only_colliding_children() {
        let state = State::in_memory();
        for (id, path, dir) in [
            ("1", "src", true),
            ("2", "src/same.txt", false),
            ("3", "dst/same.txt", false),
            ("4", "dst/keep.txt", false),
        ] {
            state.put(&row(id, path, dir)).unwrap();
        }
        state.move_paths("src", &row("1", "dst", true)).unwrap();
        let rows: Vec<_> = state.rows().unwrap().into_iter().map(|r| (r.node.id, r.path)).collect();
        let want = [("1", "dst"), ("4", "dst/keep.txt"), ("2", "dst/same.txt")]
            .map(|(id, path)| (id.to_string(), path.to_string()));
        assert_eq!(rows, want);
    }
}
