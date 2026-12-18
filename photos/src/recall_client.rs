//! Optional Recall client: this app never downloads or loads embedding models.
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    time::{Duration, Instant},
};

pub fn rank(collection: &str, query: &str, records: &[Value], limit: usize) -> Option<Vec<String>> {
    if records.is_empty() {
        return Some(Vec::new());
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(gtk::glib::user_runtime_dir);
    let socket = runtime.join("recall-for-omarchy.sock");
    rank_at(&socket, collection, query, records, limit)
}

const MAX_FRAME_BYTES: usize = 1_048_576;

enum ExchangeError {
    Disconnected,
    Fatal,
}

struct RecallConn {
    stream: UnixStream,
    buf: Vec<u8>,
}

impl RecallConn {
    fn connect(socket: &std::path::Path, deadline: Instant) -> Option<Self> {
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

fn rank_at(
    socket: &std::path::Path,
    collection: &str,
    query: &str,
    records: &[Value],
    limit: usize,
) -> Option<Vec<String>> {
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut hits = Vec::new();
    let mut conn: Option<RecallConn> = None;
    for batch in records.chunks(32) {
        let mut bytes = serde_json::to_vec(
            &json!({"api":1,"op":"records.search","collection":collection,"query":query,"records":batch,"limit":32}),
        )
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
        let allowed: HashSet<_> = batch.iter().filter_map(|r| r["id"].as_str()).collect();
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
        assert!(rank_at(&socket, "test", "travel", &records, 10).is_none());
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
            assert_eq!(rank_at(&socket, "test", "travel", &records, 10), expected);
            worker.join().unwrap();
            std::fs::remove_file(&socket).unwrap();
        }
    }

    #[test]
    fn reuses_one_connection_across_batches() {
        let dir = SocketDir::new();
        let socket = dir.path();
        let records: Vec<Value> = (0..70)
            .map(|i| json!({"id": format!("r{i}"), "text": format!("doc {i}")}))
            .collect();
        let listener = UnixListener::bind(&socket).unwrap();
        let accepts = std::sync::Arc::new(AtomicUsize::new(0));
        let requests = std::sync::Arc::new(AtomicUsize::new(0));
        let accepts_srv = accepts.clone();
        let requests_srv = requests.clone();
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            accepts_srv.fetch_add(1, Ordering::SeqCst);
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let batch_idx = requests_srv.fetch_add(1, Ordering::SeqCst);
                let req: Value = serde_json::from_str(&line).unwrap();
                let first_id = req["records"][0]["id"].as_str().unwrap();
                let score = (batch_idx + 1) as f64 / 10.0;
                let reply = json!({"api": 1, "meaning": true, "hits": [{"id": first_id, "score": score}]});
                writeln!(stream, "{reply}").unwrap();
            }
        });
        let ranked = rank_at(&socket, "test", "doc", &records, 10).unwrap();
        worker.join().unwrap();
        assert_eq!(accepts.load(Ordering::SeqCst), 1);
        assert_eq!(requests.load(Ordering::SeqCst), 3);
        assert_eq!(ranked, vec!["r64", "r32", "r0"]);
    }

    #[test]
    fn reconnects_once_if_server_closes_between_batches() {
        let dir = SocketDir::new();
        let socket = dir.path();
        let records: Vec<Value> = (0..40)
            .map(|i| json!({"id": format!("r{i}"), "text": format!("doc {i}")}))
            .collect();
        let listener = UnixListener::bind(&socket).unwrap();
        let worker = std::thread::spawn(move || {
            for batch in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut line = String::new();
                BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut line)
                    .unwrap();
                let req: Value = serde_json::from_str(&line).unwrap();
                let first_id = req["records"][0]["id"].as_str().unwrap();
                let reply = json!({"api": 1, "meaning": true, "hits": [{"id": first_id, "score": (batch + 1) as f64}]});
                writeln!(stream, "{reply}").unwrap();
                // Drop stream immediately after answering 1 batch to simulate single-request servers.
            }
        });
        let ranked = rank_at(&socket, "test", "doc", &records, 10).unwrap();
        worker.join().unwrap();
        assert_eq!(ranked, vec!["r32", "r0"]);
    }
}
