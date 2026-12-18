//! The search boxes: text matches run off the GTK main thread against an
//! in-memory, stat-cached index (`icloud_notes::index::SearchIndex`), then
//! local Recall (when its Unix socket is present) ranks the same notes by
//! meaning once typing pauses. A plain query gains Recall's other hits below
//! its text matches, as related; `~ query` shows Recall's ranking alone.
//! Recall keeps its index of the vault under a collection named for the vault,
//! the one the Qt window used.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::glib;
use icloud_notes::backend::ReadNote;
use omui::tr;
use serde_json::{Value, json};

use crate::lists::Hit;
use crate::window::Ui;

/// How long typing pauses before Recall ranks.
const PAUSE: Duration = Duration::from_millis(400);
/// How long Recall may take across all batches.
const LIMIT: Duration = Duration::from_secs(6);
/// Maximum framed request/response size exchanged with Recall (1 MiB).
const MAX_FRAME_BYTES: usize = 1_048_576;
/// Records per `records.search` batch over the persistent Unix socket.
const RECALL_BATCH: usize = 32;
/// Maximum ranked results returned by Recall.
const RECALL_LIMIT: usize = 50;

/// Which search is in flight, and its pending Recall delay.
#[derive(Default)]
pub struct Meaning {
    generation: Cell<u64>,
    delay: RefCell<Option<glib::SourceId>>,
}

fn hit(read: &icloud_notes::backend::SearchHit, related: bool) -> Hit {
    Hit {
        folder: read.folder.clone(),
        file: read.file.clone(),
        title: read.title.clone(),
        snippet: read.snippet.clone(),
        related,
    }
}

fn recall_socket_path() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(glib::user_runtime_dir);
    runtime.join("recall-for-omarchy.sock")
}

impl Ui {
    /// Marks the in-memory search index dirty without blocking the GTK main thread.
    pub fn invalidate_search_index(&self) {
        self.search_index.mark_dirty();
    }

    /// Pre-warms the in-memory search index off the GTK main thread so the first
    /// search keystroke hits memory with zero disk I/O.
    pub fn warm_search_index(&self) {
        let (vault_path, title_mode) = {
            let mut b = self.backend.borrow_mut();
            (b.vault().path().to_path_buf(), b.vault_title_mode())
        };
        let index = self.search_index.clone();
        omui::background(move || index.warm(&vault_path, &title_mode), |_| {});
    }

    /// Searches again (the query, or the vault, changed): at least two characters.
    /// Text matching runs off the GTK main thread against the in-memory index,
    /// followed by optional Recall semantic ranking over its Unix socket.
    pub fn refresh_search(&self) {
        let generation = self.meaning.generation.get() + 1;
        self.meaning.generation.set(generation);
        if let Some(source) = self.meaning.delay.take() {
            source.remove();
        }
        let query = self.query.borrow().trim().to_string();
        if query.chars().count() < 2 {
            self.hits.replace(None);
            self.search_truncated.set(false);
            return;
        }
        let Some(ui) = self.weak().upgrade() else { return };
        let (vault_path, vault_root, title_mode) = {
            let mut b = self.backend.borrow_mut();
            (
                b.vault().path().to_path_buf(),
                b.vault().root().to_string(),
                b.vault_title_mode(),
            )
        };
        let socket = recall_socket_path();
        let has_recall = socket.exists();
        let index = self.search_index.clone();
        let query_bg = query.clone();
        let weak = Rc::downgrade(&ui);
        omui::background(
            move || index.search(&vault_path, &title_mode, &query_bg, has_recall),
            move |result| {
                let Ok(found) = result else { return };
                let Some(ui) = weak.upgrade() else { return };
                if ui.meaning.generation.get() != generation {
                    return;
                }
                ui.search_truncated.set(found.truncated);
                ui.hits
                    .replace(Some(found.hits.iter().map(|found| hit(found, false)).collect()));
                let alone = query.starts_with('~');
                if !has_recall {
                    if alone {
                        ui.set_notice(|| tr("Recall unavailable or warming up · showing text matches"));
                    }
                    ui.show_lists();
                    return;
                }
                ui.show_lists();
                let asked = query.trim_start_matches('~').trim().to_string();
                let collection = collection(&vault_root);
                let weak_timer = Rc::downgrade(&ui);
                let source = glib::timeout_add_local_once(if alone { Duration::ZERO } else { PAUSE }, move || {
                    let Some(ui) = weak_timer.upgrade() else { return };
                    ui.meaning.delay.take();
                    if ui.meaning.generation.get() != generation {
                        return;
                    }
                    let read = found.read;
                    let records: Vec<Value> = read
                        .iter()
                        .map(|note| {
                            json!({
                                "id": note.path,
                                "title": note.hit.title.chars().take(1000).collect::<String>(),
                                "text": note.text,
                            })
                        })
                        .collect();
                    let weak_rank = Rc::downgrade(&ui);
                    omui::background(
                        move || rank_at(&socket, &collection, &asked, &records, RECALL_LIMIT),
                        move |ranked| {
                            if let Some(ui) = weak_rank.upgrade()
                                && ui.meaning.generation.get() == generation
                            {
                                ui.ranked(alone, &read, ranked.ok().flatten());
                            }
                        },
                    );
                });
                ui.meaning.delay.replace(Some(source));
            },
        );
    }

    /// Recall's ranking is in (`None`: it could not rank).
    fn ranked(self: &Rc<Self>, alone: bool, read: &[ReadNote], ranked: Option<Vec<String>>) {
        let by_path: HashMap<&str, &ReadNote> = read.iter().map(|note| (note.path.as_str(), note)).collect();
        // An id Recall made up, or kept from an older vault, is no ranking of these notes.
        let ranked = ranked.and_then(|ids| {
            ids.iter()
                .map(|id| by_path.get(id.as_str()).map(|note| &note.hit))
                .collect::<Option<Vec<_>>>()
        });
        if alone {
            if let Some(ranked) = &ranked {
                self.hits
                    .replace(Some(ranked.iter().map(|found| hit(found, false)).collect()));
            }
            if ranked.is_some() {
                self.set_notice(|| tr("Matches by meaning · local Recall"));
            } else {
                self.set_notice(|| tr("Recall unavailable or warming up · showing text matches"));
            }
        } else if let Some(ranked) = ranked {
            let mut hits = self.hits.borrow_mut();
            let Some(hits) = hits.as_mut() else { return };
            let shown: Vec<(String, String)> = hits.iter().map(|h| (h.folder.clone(), h.file.clone())).collect();
            hits.extend(
                ranked
                    .iter()
                    .filter(|found| !shown.contains(&(found.folder.clone(), found.file.clone())))
                    .map(|found| hit(found, true)),
            );
        }
        self.show_vault();
    }
}

/// Recall's collection for the vault at `root`: the Qt window's name for it.
fn collection(root: &str) -> String {
    let digest = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, root.as_bytes()).unwrap_or_default();
    format!("icloud-notes:{}", &digest[..24.min(digest.len())])
}

enum ExchangeError {
    Disconnected,
    Fatal,
}

struct RecallConn {
    stream: UnixStream,
    buf: Vec<u8>,
}

impl RecallConn {
    fn connect(socket: &Path, deadline: Instant) -> Option<Self> {
        let timeout = deadline.checked_duration_since(Instant::now())?;
        let stream = UnixStream::connect(socket).ok()?;
        stream.set_read_timeout(Some(timeout)).ok()?;
        stream.set_write_timeout(Some(timeout)).ok()?;
        Some(Self {
            stream,
            buf: Vec::new(),
        })
    }

    fn exchange(&mut self, bytes: &[u8], deadline: Instant) -> Result<Vec<u8>, ExchangeError> {
        let timeout = deadline
            .checked_duration_since(Instant::now())
            .ok_or(ExchangeError::Fatal)?;
        self.stream
            .set_write_timeout(Some(timeout))
            .map_err(|_| ExchangeError::Disconnected)?;
        self.stream.write_all(bytes).map_err(|_| ExchangeError::Disconnected)?;
        loop {
            if let Some(end) = self.buf.iter().position(|b| *b == b'\n') {
                if end + 1 > MAX_FRAME_BYTES {
                    return Err(ExchangeError::Fatal);
                }
                let line: Vec<u8> = self.buf.drain(..=end).collect();
                return Ok(line);
            }
            if self.buf.len() > MAX_FRAME_BYTES {
                return Err(ExchangeError::Fatal);
            }
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or(ExchangeError::Fatal)?;
            self.stream
                .set_read_timeout(Some(remaining))
                .map_err(|_| ExchangeError::Disconnected)?;
            let mut chunk = [0u8; 8192];
            let count = match self.stream.read(&mut chunk) {
                Ok(0) => return Err(ExchangeError::Disconnected),
                Ok(n) => n,
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                    return Err(ExchangeError::Fatal);
                }
                Err(_) => return Err(ExchangeError::Disconnected),
            };
            self.buf.extend_from_slice(&chunk[..count]);
        }
    }
}

/// Talks directly to Recall's local Unix socket (`records.search`) reusing one
/// connection across 32-record batches (with 1-shot reconnect on EOF). Never
/// spawns a subprocess and never starts or configures Recall.
fn rank_at(socket: &Path, collection: &str, query: &str, records: &[Value], limit: usize) -> Option<Vec<String>> {
    if records.is_empty() {
        return Some(Vec::new());
    }
    let deadline = Instant::now() + LIMIT;
    let mut hits = Vec::new();
    let mut conn: Option<RecallConn> = None;
    for batch in records.chunks(RECALL_BATCH) {
        let mut bytes = serde_json::to_vec(&json!({
            "api": 1,
            "op": "records.search",
            "collection": collection,
            "query": query,
            "records": batch,
            "limit": RECALL_BATCH,
        }))
        .ok()?;
        if bytes.len() >= MAX_FRAME_BYTES {
            return None;
        }
        bytes.push(b'\n');
        let line = match conn.as_mut() {
            Some(c) => match c.exchange(&bytes, deadline) {
                Ok(line) => line,
                Err(ExchangeError::Disconnected) => {
                    drop(conn.take());
                    let mut fresh = RecallConn::connect(socket, deadline)?;
                    let line = fresh.exchange(&bytes, deadline).ok()?;
                    conn = Some(fresh);
                    line
                }
                Err(ExchangeError::Fatal) => return None,
            },
            None => {
                let mut fresh = RecallConn::connect(socket, deadline)?;
                let line = fresh.exchange(&bytes, deadline).ok()?;
                conn = Some(fresh);
                line
            }
        };
        if line.len() > MAX_FRAME_BYTES || line.last() != Some(&b'\n') {
            return None;
        }
        let reply: Value = serde_json::from_slice(&line).ok()?;
        if reply["api"] != 1 || reply["meaning"] != true || reply.get("error").is_some() {
            return None;
        }
        let allowed: HashSet<&str> = batch.iter().filter_map(|r| r["id"].as_str()).collect();
        for hit in reply["hits"].as_array()? {
            let id = hit["id"].as_str()?;
            let score = hit["score"].as_f64()?;
            if !allowed.contains(id) || !score.is_finite() {
                return None;
            }
            hits.push((id.to_owned(), score));
        }
    }
    hits.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut seen = HashSet::new();
    Some(
        hits.into_iter()
            .filter_map(|(id, _)| seen.insert(id.clone()).then_some(id))
            .take(limit)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::net::UnixListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct SocketDir(PathBuf);

    impl SocketDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let pid = std::process::id();
            loop {
                let name = format!("nr-{pid:x}-{}", NEXT.fetch_add(1, Ordering::Relaxed));
                let mut dir = std::env::temp_dir().join(&name);
                if dir.join("s").as_os_str().as_encoded_bytes().len() > 100 {
                    dir = PathBuf::from("/tmp").join(&name);
                }
                match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                    Ok(()) => return Self(dir),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("create temp socket dir: {e}"),
                }
            }
        }

        fn path(&self) -> PathBuf {
            self.0.join("s")
        }
    }

    impl Drop for SocketDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn recall_ranks_directly_over_unix_socket_and_rejects_unscoped_or_invalid_replies() {
        let dir = SocketDir::new();
        let socket = dir.path();
        let records = [
            json!({"id": "a.md", "title": "A", "text": "# A\n"}),
            json!({"id": "b.md", "title": "B", "text": "# B\n"}),
        ];
        // Unreachable socket returns None cleanly.
        assert_eq!(rank_at(&socket, "icloud-notes:x", "q", &records, 10), None);

        for (reply, expected) in [
            (
                r#"{"api":1,"meaning":true,"hits":[{"id":"b.md","score":0.9},{"id":"a.md","score":0.4}]}"#,
                Some(vec!["b.md".to_string(), "a.md".to_string()]),
            ),
            // Out-of-scope id is rejected.
            (
                r#"{"api":1,"meaning":true,"hits":[{"id":"ghost.md","score":0.9}]}"#,
                None,
            ),
            // Not ready, error, wrong api, or malformed JSON -> None.
            (r#"{"api":1,"meaning":false,"hits":[]}"#, None),
            (r#"{"api":1,"meaning":true,"error":"warming up","hits":[]}"#, None),
            (r#"{"api":2,"meaning":true,"hits":[]}"#, None),
            ("not json", None),
        ] {
            let listener = UnixListener::bind(&socket).unwrap();
            let answer = reply.to_string();
            let worker = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut line = String::new();
                BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut line)
                    .unwrap();
                let req: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(req["op"], "records.search");
                assert_eq!(req["collection"], "icloud-notes:x");
                writeln!(stream, "{answer}").unwrap();
            });
            assert_eq!(
                rank_at(&socket, "icloud-notes:x", "q", &records, 10),
                expected,
                "{reply}"
            );
            worker.join().unwrap();
            let _ = std::fs::remove_file(&socket);
        }
    }

    #[test]
    fn recall_reuses_one_socket_connection_across_batches() {
        let dir = SocketDir::new();
        let socket = dir.path();
        let records: Vec<Value> = (0..70)
            .map(|i| json!({"id": format!("n{i}.md"), "title": format!("N{i}"), "text": format!("body {i}")}))
            .collect();
        let listener = UnixListener::bind(&socket).unwrap();
        let accepts = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(AtomicUsize::new(0));
        let a = accepts.clone();
        let r = requests.clone();
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            a.fetch_add(1, Ordering::SeqCst);
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let idx = r.fetch_add(1, Ordering::SeqCst);
                let req: Value = serde_json::from_str(&line).unwrap();
                let first_id = req["records"][0]["id"].as_str().unwrap();
                let reply =
                    json!({"api": 1, "meaning": true, "hits": [{"id": first_id, "score": (idx + 1) as f64 / 10.0}]});
                writeln!(stream, "{reply}").unwrap();
            }
        });
        let ranked = rank_at(&socket, "icloud-notes:x", "body", &records, 10).unwrap();
        worker.join().unwrap();
        assert_eq!(accepts.load(Ordering::SeqCst), 1);
        assert_eq!(requests.load(Ordering::SeqCst), 3);
        assert_eq!(ranked, vec!["n64.md", "n32.md", "n0.md"]);
    }

    #[test]
    fn the_collection_is_named_for_the_vault_as_the_qt_window_named_it() {
        assert_eq!(
            collection("/home/me/Documents/Notes"),
            "icloud-notes:fbae688d4c81d09019a92a40"
        );
    }
}
