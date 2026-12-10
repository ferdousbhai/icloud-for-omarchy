//! `icloud photos search --like` asks Recall, the owner's local search by
//! meaning, where it is installed and running, which of the cached previews
//! look like some words. This crate downloads and loads no model: Recall
//! does the seeing.
//!
//! Recall is not told of the preview cache as a folder to index. Each
//! question hands it the records to rank, a preview's id and the path of
//! its file, over its socket (`records.search`, at most 32 a request), and
//! it keeps each picture's vector under the collection [`COLLECTION`], keyed
//! by the record as it was written and the file's size and date. So the
//! window's search field and the command write a record the same way
//! ([`record`]) under the same collection, and a preview either of them
//! asked about is not looked at again for the other. Nothing here starts
//! Recall or changes its settings.
//!
//! The window asks through `recall_client.rs` beside this file, which stays
//! as it is: it is the copy Cloud Mail and Cloud Calendar share byte for
//! byte (`SHARED_SUPPORT.md`), it needs GTK, which the command does not
//! link, and it gives up after a few seconds without saying why, as a
//! search field should. The command needs the reason and the patience for a
//! first look at every preview, so it has this client of the same protocol.
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// The collection Recall keeps the previews' vectors under.
pub const COLLECTION: &str = "icloud-photos";

/// Records a request, as Recall takes them at most.
pub const BATCH: usize = 32;

/// The most of one answer that is read.
const MOST: usize = 1_048_576;

/// Why Recall gave no ranking.
#[derive(Debug, PartialEq)]
pub enum Failure {
    /// Nothing answers at its socket: not installed, or its service is not running.
    NotRunning,
    /// It answered with something else than a ranking, or too late: why.
    Failed(String),
}

/// Recall's socket: `$XDG_RUNTIME_DIR/recall-for-omarchy.sock`, or the one of `/run/user/UID`.
pub fn socket() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", rustix::process::getuid().as_raw())))
        .join("recall-for-omarchy.sock")
}

/// Whether anything answers at `socket`.
pub fn running(socket: &Path) -> bool {
    UnixStream::connect(socket).is_ok()
}

/// The record of one cached preview: the same from the window and from the
/// command, since Recall keeps a vector by the record as it was written.
pub fn record(id: &str, filename: &str, preview: &Path) -> Value {
    json!({"id":id,"title":filename,"text":"","kind":"image","path":preview})
}

/// Every record with how like `query` Recall finds it, best first. The
/// whole of it has `whole` at most, and each request `each` where given (a
/// preview Recall has not seen yet is looked at then, which takes it a
/// while); `asked` hears how many records have been answered for so far.
/// Only ids that were handed over come back, each once.
pub fn scores(
    socket: &Path,
    collection: &str,
    query: &str,
    records: &[Value],
    whole: Duration,
    each: Option<Duration>,
    mut asked: impl FnMut(usize),
) -> Result<Vec<(String, f64)>, Failure> {
    let failed = |why: &str| Failure::Failed(why.to_owned());
    let deadline = Instant::now() + whole;
    let mut hits = Vec::new();
    let mut done = 0;
    for batch in records.chunks(BATCH) {
        let mut bytes = serde_json::to_vec(
            &json!({"api":1,"op":"records.search","collection":collection,"query":query,"records":batch,"limit":BATCH}),
        )
        .map_err(|e| failed(&e.to_string()))?;
        if bytes.len() >= MOST {
            return Err(failed("the question is too long"));
        }
        bytes.push(b'\n');
        let mut stream = UnixStream::connect(socket).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => Failure::NotRunning,
            _ => failed(&format!("its socket could not be reached: {e}")),
        })?;
        let until = each.map_or(deadline, |each| deadline.min(Instant::now() + each));
        let late = || failed("it did not answer in time");
        let left = |until: Instant| until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero());
        let timeout = left(until).ok_or_else(late)?;
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|e| failed(&e.to_string()))?;
        stream
            .set_write_timeout(Some(timeout))
            .map_err(|e| failed(&e.to_string()))?;
        stream.write_all(&bytes).map_err(|_| late())?;
        let mut line = Vec::new();
        loop {
            stream
                .set_read_timeout(Some(left(until).ok_or_else(late)?))
                .map_err(|e| failed(&e.to_string()))?;
            let mut chunk = [0u8; 8192];
            let count = stream.read(&mut chunk).map_err(|_| late())?;
            if count == 0 {
                return Err(failed("it closed without an answer"));
            }
            line.extend_from_slice(&chunk[..count]);
            if line.len() > MOST {
                return Err(failed("its answer is too long"));
            }
            if let Some(end) = line.iter().position(|b| *b == b'\n') {
                line.truncate(end + 1);
                break;
            }
        }
        let reply: Value = serde_json::from_slice(&line).map_err(|_| failed("its answer is not JSON"))?;
        if let Some(error) = reply.get("error") {
            let said: String = error.as_str().unwrap_or("an error").chars().take(200).collect();
            return Err(failed(&format!("it said: {}", said.replace(char::is_control, " "))));
        }
        if reply["api"] != 1 || reply["meaning"] != true {
            return Err(failed(
                "it speaks another version of this, or does not search by meaning",
            ));
        }
        let allowed: HashSet<_> = batch.iter().filter_map(|r| r["id"].as_str()).collect();
        let unreadable = || failed("its answer is not a ranking of what was asked");
        for hit in reply["hits"].as_array().ok_or_else(unreadable)? {
            let id = hit["id"].as_str().ok_or_else(unreadable)?;
            let score = hit["score"].as_f64().ok_or_else(unreadable)?;
            if !allowed.contains(id) || !score.is_finite() {
                return Err(unreadable());
            }
            hits.push((id.to_owned(), score));
        }
        done += batch.len();
        asked(done);
    }
    hits.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut seen = HashSet::new();
    Ok(hits.into_iter().filter(|(id, _)| seen.insert(id.clone())).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct SocketDir(PathBuf);

    impl SocketDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let pid = std::process::id();
            loop {
                let name = format!("rc-{pid:x}-{}", NEXT.fetch_add(1, Ordering::Relaxed));
                let mut dir = std::env::temp_dir().join(&name);
                // Keep the socket path well below Unix sockaddr_un::sun_path (108 bytes on Linux).
                if dir.join("s").as_os_str().as_encoded_bytes().len() > 100 {
                    dir = PathBuf::from("/tmp").join(&name);
                }
                match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                    Ok(()) => return Self(dir),
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(err) => panic!("create temp socket dir {}: {err}", dir.display()),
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
    fn optional_service_and_scoped_results() {
        let dir = SocketDir::new();
        let socket = dir.path();
        let records = vec![json!({"id":"current","text":"holiday"})];
        let rank_at = |socket: &Path, collection: &str, query: &str, records: &[Value], limit: usize| {
            scores(socket, collection, query, records, Duration::from_secs(6), None, |_| {})
                .map(|scored| scored.into_iter().map(|(id, _)| id).take(limit).collect::<Vec<_>>())
        };
        assert_eq!(
            rank_at(&socket, "test", "travel", &records, 10),
            Err(Failure::NotRunning)
        );
        for reply in [
            json!({"api":1,"meaning":true,"hits":[{"id":"current","score":0.8}]}),
            json!({"api":1,"meaning":true,"hits":[{"id":"deleted","score":0.9}]}),
            json!({"api":2,"meaning":true,"hits":[]}),
        ] {
            let listener = UnixListener::bind(&socket).unwrap();
            let expected =
                (reply["api"] == 1 && reply["hits"][0]["id"] == "current").then(|| vec!["current".to_owned()]);
            let worker = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = String::new();
                BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut request)
                    .unwrap();
                let request: Value = serde_json::from_str(&request).unwrap();
                assert_eq!(request["collection"], "test");
                writeln!(stream, "{reply}").unwrap();
            });
            assert_eq!(rank_at(&socket, "test", "travel", &records, 10).ok(), expected);
            worker.join().unwrap();
            std::fs::remove_file(&socket).unwrap();
        }
    }
}
