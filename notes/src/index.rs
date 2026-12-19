//! In-memory, stat-cached Notes search index for the GTK4 window.
//!
//! Avoids re-reading every `.md` file from disk on every keystroke and runs
//! off the GTK main thread. Callers mark it dirty via an atomic flag whenever
//! `gio::FileMonitor`, local saves, or syncs touch the vault; on refresh, only
//! new or changed `(mtime, size)` files are read from disk.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::backend::{ReadNote, SearchHit, WINDOW_SEARCH_NOTES, WindowSearch};
use crate::files::{for_each_note_file, modified_ms, read_text};
use crate::syncmodel;
use crate::text::{contains_folded, folded, left_utf16, split_path, utf16_len};

#[derive(Debug, Clone)]
struct IndexedNote {
    path: String,
    folder: String,
    file: String,
    modified_ms: i64,
    size: u64,
    title: String,
    default_snippet: String,
    text: String,
    recall_text: String,
}

#[derive(Debug, Default)]
struct Inner {
    root: PathBuf,
    title_mode: String,
    initialized: bool,
    entries: Vec<IndexedNote>,
    truncated: bool,
    /// Number of full file reads performed across all syncs (for tests/metrics).
    disk_reads: usize,
}

impl Inner {
    fn sync_from_disk(&mut self, root: &Path, title_mode: &str) {
        let same_vault = self.initialized && self.root == root && self.title_mode == title_mode;
        let mut previous: HashMap<String, IndexedNote> = if same_vault {
            std::mem::take(&mut self.entries)
                .into_iter()
                .map(|n| (n.path.clone(), n))
                .collect()
        } else {
            self.entries.clear();
            HashMap::new()
        };

        let mut next = Vec::with_capacity(previous.len());
        let mut truncated = false;
        let mut scanned = 0usize;

        for_each_note_file(root, &mut |relative, path| {
            if scanned >= WINDOW_SEARCH_NOTES {
                truncated = true;
                return false;
            }
            scanned += 1;
            let (modified, size) = fs::metadata(path).map_or((0, 0), |m| (modified_ms(&m), m.len()));
            if let Some(cached) = previous.remove(relative)
                && cached.modified_ms == modified
                && cached.size == size
            {
                next.push(cached);
                return true;
            }
            self.disk_reads += 1;
            let text = read_text(path, None);
            let (folder, file) = split_path(relative);
            let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
            let preview = syncmodel::preview_note(&text, stem, title_mode);
            let recall_text = if text.len() > 4000 {
                left_utf16(&text, 4000)
            } else {
                text.clone()
            };
            next.push(IndexedNote {
                path: relative.to_string(),
                folder: folder.to_string(),
                file: file.to_string(),
                modified_ms: modified,
                size,
                title: preview.title,
                default_snippet: preview.snippet,
                text,
                recall_text,
            });
            true
        });

        self.root = root.to_path_buf();
        self.title_mode = title_mode.to_string();
        self.initialized = true;
        self.entries = next;
        self.truncated = truncated;
    }

    fn query(&self, raw_query: &str, read_all: bool) -> WindowSearch {
        let query = raw_query.trim();
        let query = query.strip_prefix('~').map_or(query, str::trim);
        let mut found = WindowSearch::default();
        if utf16_len(query) < 2 {
            return found;
        }
        let needle = folded(query);
        found.truncated = self.truncated;
        for entry in &self.entries {
            let hit = SearchHit {
                folder: entry.folder.clone(),
                file: entry.file.clone(),
                title: entry.title.clone(),
                snippet: entry.default_snippet.clone(),
            };
            if read_all {
                found.read.push(ReadNote {
                    path: entry.path.clone(),
                    text: entry.recall_text.clone(),
                    hit: hit.clone(),
                });
            }
            if !contains_folded(&entry.text, &needle) && !contains_folded(&entry.title, &needle) {
                continue;
            }
            let snippet = entry
                .text
                .split('\n')
                .filter(|line| contains_folded(line, &needle))
                .map(|line| left_utf16(&syncmodel::strip_markdown_lead(line), 120))
                .find(|snippet| !snippet.is_empty());
            found.hits.push(SearchHit {
                snippet: snippet.unwrap_or_else(|| entry.default_snippet.clone()),
                ..hit
            });
        }
        found
    }
}

/// Thread-safe, incrementally updated search index shared between the GTK main
/// thread (which only does lock-free atomic invalidations) and background
/// worker threads (which sync changed files and run queries).
#[derive(Debug, Default)]
pub struct SearchIndex {
    dirty: AtomicBool,
    inner: Mutex<Inner>,
}

impl SearchIndex {
    pub fn new() -> Self {
        Self {
            dirty: AtomicBool::new(true),
            inner: Mutex::new(Inner::default()),
        }
    }

    /// Marks the index dirty without blocking or taking a lock (safe on the UI
    /// thread whenever a file monitor, save, or sync changes the vault).
    pub fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Release);
    }

    /// Incrementally syncs new/modified/deleted files from disk if dirty or not
    /// yet built for `(root, title_mode)`.
    pub fn warm(&self, root: &Path, title_mode: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let need_sync = self.dirty.swap(false, Ordering::AcqRel)
            || !inner.initialized
            || inner.root != root
            || inner.title_mode != title_mode;
        if need_sync {
            inner.sync_from_disk(root, title_mode);
        }
    }

    /// Refreshes changed files if dirty, then executes a window search entirely
    /// from the in-memory index.
    pub fn search(&self, root: &Path, title_mode: &str, query: &str, read_all: bool) -> WindowSearch {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let need_sync = self.dirty.swap(false, Ordering::AcqRel)
            || !inner.initialized
            || inner.root != root
            || inner.title_mode != title_mode;
        if need_sync {
            inner.sync_from_disk(root, title_mode);
        }
        inner.query(query, read_all)
    }

    #[cfg(test)]
    fn disk_reads(&self) -> usize {
        self.inner.lock().unwrap().disk_reads
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_index_reuses_unchanged_files_and_picks_up_edits_and_deletes() {
        let dir = icloud_session::temp::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("Alpha.md"), "# Alpha\nbuy eggs and milk\n").unwrap();
        fs::write(root.join("Beta.md"), "# Beta\nquarterly plan\n").unwrap();
        fs::create_dir_all(root.join("Work")).unwrap();
        fs::write(root.join("Work/Gamma.md"), "# Gamma\nvery fresh eggs\n").unwrap();

        let idx = SearchIndex::new();
        let first = idx.search(root, "in-body", "eggs", true);
        assert_eq!(first.hits.len(), 2);
        assert_eq!(first.read.len(), 3);
        assert!(!first.truncated);
        assert_eq!(idx.disk_reads(), 3);

        // Second search without dirty flag does ZERO disk reads.
        let second = idx.search(root, "in-body", "eggs, very", false);
        assert_eq!(second.hits.len(), 0);
        let third = idx.search(root, "in-body", "very fresh", false);
        assert_eq!(third.hits.len(), 1);
        assert_eq!(third.hits[0].file, "Gamma.md");
        assert_eq!(idx.disk_reads(), 3);

        // Mark dirty after modifying ONLY one file (change size so stat differs even within same ms).
        fs::write(
            root.join("Alpha.md"),
            "# Alpha\nbuy eggs, very fresh organic eggs today\n",
        )
        .unwrap();
        idx.mark_dirty();
        let fourth = idx.search(root, "in-body", "organic", false);
        assert_eq!(fourth.hits.len(), 1);
        assert_eq!(fourth.hits[0].file, "Alpha.md");
        assert_eq!(idx.disk_reads(), 4, "only the 1 modified file should be re-read");

        // Deleting a file removes it from the index without re-reading remaining files.
        fs::remove_file(root.join("Beta.md")).unwrap();
        idx.mark_dirty();
        let fifth = idx.search(root, "in-body", "quarterly", true);
        assert!(fifth.hits.is_empty());
        assert_eq!(fifth.read.len(), 2);
        assert_eq!(idx.disk_reads(), 4, "unchanged files should not be re-read on delete");

        // Tilde semantic prefix strips '~' for text matching, matching Backend::search_window.
        let tilde = idx.search(root, "in-body", "~ organic", true);
        assert_eq!(tilde.hits.len(), 1);
        assert_eq!(tilde.read.len(), 2);
    }
}
