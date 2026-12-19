//! Self-contained HTTP/1.1 client over plain TCP and system `libcurl` TLS (`crate::curl`),
//! with HTTP/1.1 keep-alive connection pooling, transparent gzip decoding (`flate2`),
//! streaming request/response bodies, and offline error classification.

use std::fmt::{self, Write as _};
use std::io::{self, BufRead, BufReader, IoSlice, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::os::fd::AsRawFd;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;

use crate::curl::{self, ConnectError, Timeouts};

const MAX_HEAD_BYTES: usize = 64 * 1024;
const MAX_HEADERS: usize = 256;
const MAX_CHUNK_LINE_BYTES: usize = 4 * 1024;
const POOL_IDLE_TTL: Duration = Duration::from_secs(45);

/// Errors returned by [`Agent::send`].
#[derive(Debug)]
pub enum HttpError {
    /// DNS failed, connect failed, or connect timed out (no network).
    Offline(String),
    /// Any other I/O, TLS, timeout, or HTTP framing error.
    Other(String),
}

impl HttpError {
    pub fn is_offline(&self) -> bool {
        matches!(self, Self::Offline(_))
    }
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Offline(m) | Self::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for HttpError {}

/// Configuration for an [`Agent`].
#[derive(Clone, Debug)]
pub struct AgentConfig {
    pub timeout_connect: Option<Duration>,
    pub timeout_read: Option<Duration>,
    pub timeout_write: Option<Duration>,
    pub timeout_global: Option<Duration>,
    pub max_idle_connections: usize,
    pub max_idle_connections_per_host: usize,
    pub user_agent: String,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            timeout_connect: Some(Duration::from_secs(10)),
            timeout_read: Some(Duration::from_secs(120)),
            timeout_write: Some(Duration::from_secs(120)),
            timeout_global: None,
            max_idle_connections: 100,
            max_idle_connections_per_host: 8,
            user_agent: concat!("icloud-session/", env!("CARGO_PKG_VERSION")).to_string(),
        }
    }
}

/// Request payload passed to [`Agent::send`].
pub enum RequestBody<'a> {
    Empty,
    Bytes(&'a [u8]),
    Reader { reader: &'a mut dyn Read, len: u64 },
}

/// Pooled HTTP/1.1 client. Cheap to clone and safe to share across threads.
#[derive(Clone)]
pub struct Agent {
    config: Arc<AgentConfig>,
    pool: Arc<Pool>,
}

impl Agent {
    pub fn new(config: AgentConfig) -> Self {
        let pool = Arc::new(Pool::new(
            config.max_idle_connections,
            config.max_idle_connections_per_host,
        ));
        Self {
            config: Arc::new(config),
            pool,
        }
    }

    /// Sends one HTTP/1.1 request without following redirects and without treating
    /// non-2xx statuses as errors.
    pub fn send(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        mut body: RequestBody<'_>,
    ) -> Result<Response, HttpError> {
        let parsed = ParsedUrl::parse(url).map_err(|e| HttpError::Other(e.to_string()))?;
        validate_outgoing(method, &parsed.target, &parsed.host_header, headers)
            .map_err(|e| HttpError::Other(e.to_string()))?;

        let deadline = self.config.timeout_global.map(|d| Instant::now() + d);
        let timeouts = Timeouts {
            connect: self.config.timeout_connect,
            read: self.config.timeout_read,
            write: self.config.timeout_write,
            deadline,
        };

        let content_len = match &body {
            RequestBody::Empty => matches!(method, "POST" | "PUT" | "PATCH").then_some(0),
            RequestBody::Bytes(b) => Some(b.len() as u64),
            RequestBody::Reader { len, .. } => Some(*len),
        };
        let head = build_request_head(method, &parsed, &self.config.user_agent, headers, content_len);

        let key = PoolKey {
            host: parsed.host.to_ascii_lowercase(),
            port: parsed.port,
            tls: parsed.tls,
        };
        let replayable = !matches!(body, RequestBody::Reader { .. });

        let mut attempt_reused = replayable;
        loop {
            let (mut reader, reused) = if attempt_reused {
                match self.pool.take(&key) {
                    Some(pooled) => (pooled, true),
                    None => (BufReader::new(Connection::open(&parsed, timeouts)?), false),
                }
            } else {
                (BufReader::new(Connection::open(&parsed, timeouts)?), false)
            };

            if let Err(e) = reader.get_ref().apply_timeouts(timeouts) {
                if reused {
                    attempt_reused = false;
                    continue;
                }
                return Err(HttpError::Other(e.to_string()));
            }

            let write_res = write_request_body(reader.get_mut(), head.as_bytes(), &mut body);
            if let Err(e) = write_res {
                if reused && replayable && is_stale_reuse_error(&e) {
                    attempt_reused = false;
                    continue;
                }
                return Err(HttpError::Other(e.to_string()));
            }

            let parsed_head = match read_non_1xx_head(&mut reader) {
                Ok(h) => h,
                Err(e) if reused && replayable && is_stale_reuse_error(&e) => {
                    attempt_reused = false;
                    continue;
                }
                Err(e) => return Err(HttpError::Other(e.to_string())),
            };

            let framing = determine_framing(method, parsed_head.status, &parsed_head.headers)
                .map_err(|e| HttpError::Other(e.to_string()))?;

            let keep_alive = !matches!(framing, Framing::UntilClose)
                && if parsed_head.minor == 0 {
                    connection_header_has(&parsed_head.headers, "keep-alive")
                } else {
                    !connection_header_has(&parsed_head.headers, "close")
                };

            let raw_body = RawBody {
                reader: Some(reader),
                framing,
                deadline,
                pool: keep_alive.then(|| (key, self.pool.clone())),
            };

            let gzipped = !matches!(raw_body.framing, Framing::Length(0))
                && header_value(&parsed_head.headers, "content-encoding")
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case("gzip"));

            let response_body = if gzipped {
                ResponseBody::Gzip(Box::new(GzipBody {
                    decoder: GzDecoder::new(raw_body),
                    eof: false,
                }))
            } else {
                ResponseBody::Plain(Box::new(raw_body))
            };

            return Ok(Response {
                status: parsed_head.status,
                headers: parsed_head.headers,
                body: response_body,
            });
        }
    }
}

/// An HTTP/1.1 response with streaming (and transparently gunzipped) body.
pub struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: ResponseBody,
}

impl Response {
    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        let lower = name.to_ascii_lowercase();
        self.headers.iter().find(|(k, _)| *k == lower).map(|(_, v)| v.as_str())
    }

    pub fn headers_all(&self, name: &str) -> Vec<&str> {
        let lower = name.to_ascii_lowercase();
        self.headers
            .iter()
            .filter(|(k, _)| *k == lower)
            .map(|(_, v)| v.as_str())
            .collect()
    }

    pub fn into_reader(self) -> ResponseBody {
        self.body
    }

    #[cfg(test)]
    pub(crate) fn from_bytes(status: u16, bytes: Vec<u8>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: ResponseBody::Memory(io::Cursor::new(bytes)),
        }
    }
}

/// Streaming response body reader.
pub enum ResponseBody {
    Plain(Box<RawBody>),
    Gzip(Box<GzipBody>),
    #[cfg(test)]
    Memory(io::Cursor<Vec<u8>>),
}

impl Read for ResponseBody {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(b) => b.read(buf),
            Self::Gzip(b) => b.read(buf),
            #[cfg(test)]
            Self::Memory(c) => c.read(buf),
        }
    }
}

pub struct GzipBody {
    decoder: GzDecoder<RawBody>,
    eof: bool,
}

impl Read for GzipBody {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.eof {
            return Ok(0);
        }
        let n = self.decoder.read(buf)?;
        if n == 0 {
            self.eof = true;
            // Consume any trailing chunk terminator (`0\r\n\r\n`) so the keep-alive
            // connection returns cleanly to the pool.
            let mut drain = [0u8; 64];
            let _ = self.decoder.get_mut().read(&mut drain);
        }
        Ok(n)
    }
}

// ── URL parsing & header validation ──────────────────────────────────────────

struct ParsedUrl {
    tls: bool,
    host: String,
    port: u16,
    host_header: String,
    target: String,
}

impl ParsedUrl {
    fn parse(raw: &str) -> io::Result<Self> {
        let (tls, default_port, rest) = if let Some(r) = raw.strip_prefix("https://") {
            (true, 443u16, r)
        } else if let Some(r) = raw.strip_prefix("http://") {
            (false, 80u16, r)
        } else {
            return Err(bad("unsupported URL scheme (expected http:// or https://)"));
        };
        let rest = rest.split('#').next().unwrap_or(rest);
        let (authority, target) = match rest.find(['/', '?']) {
            Some(pos) => {
                let (a, t) = rest.split_at(pos);
                let target = if t.starts_with('/') {
                    t.to_string()
                } else {
                    format!("/{t}")
                };
                (a, target)
            }
            None => (rest, "/".to_string()),
        };
        if authority.is_empty() || authority.contains('@') {
            return Err(bad("invalid URL authority"));
        }
        let (host, port) = if let Some(after_bracket) = authority.strip_prefix('[') {
            let close = after_bracket.find(']').ok_or_else(|| bad("unclosed IPv6 bracket"))?;
            let host = &after_bracket[..close];
            let suffix = &after_bracket[close + 1..];
            let port = if suffix.is_empty() {
                default_port
            } else if let Some(p) = suffix.strip_prefix(':') {
                p.parse::<u16>().map_err(|_| bad("invalid port"))?
            } else {
                return Err(bad("invalid IPv6 authority"));
            };
            (host.to_string(), port)
        } else if let Some((h, p)) = authority.rsplit_once(':') {
            let port = p.parse::<u16>().map_err(|_| bad("invalid port"))?;
            (h.to_string(), port)
        } else {
            (authority.to_string(), default_port)
        };
        if host.is_empty() || has_crlf_or_nul(&host) || host.bytes().any(|b| b.is_ascii_whitespace()) {
            return Err(bad("invalid URL host"));
        }
        let bare = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.clone()
        };
        let host_header = if port == default_port {
            bare
        } else {
            format!("{bare}:{port}")
        };
        Ok(Self {
            tls,
            host,
            port,
            host_header,
            target,
        })
    }
}

fn bad(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

fn has_crlf_or_nul(text: &str) -> bool {
    text.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0'))
}

fn validate_outgoing(method: &str, target: &str, host: &str, headers: &[(&str, &str)]) -> io::Result<()> {
    if method.is_empty()
        || !method.bytes().all(|b| b.is_ascii_uppercase())
        || target.is_empty()
        || !target.starts_with('/')
        || target.bytes().any(|b| b <= b' ' || b == 0x7f)
        || host.is_empty()
        || has_crlf_or_nul(host)
        || host.bytes().any(|b| b.is_ascii_whitespace())
    {
        return Err(bad("invalid outgoing HTTP request line or host"));
    }
    for (name, value) in headers {
        if name.is_empty() || name.bytes().any(|b| b <= b' ' || b == b':' || b == 0x7f) || has_crlf_or_nul(value) {
            return Err(bad("invalid outgoing HTTP header"));
        }
    }
    Ok(())
}

fn build_request_head(
    method: &str,
    url: &ParsedUrl,
    user_agent: &str,
    headers: &[(&str, &str)],
    content_length: Option<u64>,
) -> String {
    let mut head = format!(
        "{method} {} HTTP/1.1\r\nhost: {}\r\nconnection: keep-alive\r\n",
        url.target, url.host_header
    );
    let has = |target: &str| headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(target));
    if !has("user-agent") && !user_agent.is_empty() {
        let _ = write!(head, "user-agent: {user_agent}\r\n");
    }
    if !has("accept-encoding") {
        head.push_str("accept-encoding: gzip\r\n");
    }
    for (name, value) in headers {
        let _ = write!(head, "{name}: {value}\r\n");
    }
    if let Some(len) = content_length
        && !has("content-length")
    {
        let _ = write!(head, "content-length: {len}\r\n");
    }
    head.push_str("\r\n");
    head
}

// ── Connection & framing ─────────────────────────────────────────────────────

enum Connection {
    Plain(TcpStream),
    Tls(curl::Stream),
}

impl Connection {
    fn open(url: &ParsedUrl, timeouts: Timeouts) -> Result<Self, HttpError> {
        if url.tls {
            return match curl::connect(&url.host, url.port, timeouts) {
                Ok(stream) => Ok(Self::Tls(stream)),
                Err(ConnectError::Offline(m)) => Err(HttpError::Offline(m)),
                Err(ConnectError::Other(m)) => Err(HttpError::Other(m)),
            };
        }
        let eff_connect = timeouts
            .effective(timeouts.connect)
            .map_err(|e| HttpError::Offline(e.to_string()))?;
        let addrs: Vec<SocketAddr> = if let Ok(ip) = url.host.parse::<IpAddr>() {
            vec![SocketAddr::new(ip, url.port)]
        } else {
            (url.host.as_str(), url.port)
                .to_socket_addrs()
                .map_err(|e| HttpError::Offline(e.to_string()))?
                .collect()
        };
        let socket = connect_tcp(&addrs, eff_connect)?;
        let _ = socket.set_nodelay(true);
        let conn = Self::Plain(socket);
        conn.apply_timeouts(timeouts)
            .map_err(|e| HttpError::Other(e.to_string()))?;
        Ok(conn)
    }

    fn socket(&self) -> &TcpStream {
        match self {
            Self::Plain(s) => s,
            Self::Tls(s) => s.socket(),
        }
    }

    fn apply_timeouts(&self, timeouts: Timeouts) -> io::Result<()> {
        match self {
            Self::Plain(socket) => {
                socket.set_read_timeout(timeouts.effective(timeouts.read)?)?;
                socket.set_write_timeout(timeouts.effective(timeouts.write)?)?;
                Ok(())
            }
            Self::Tls(stream) => {
                stream.set_timeouts(timeouts);
                Ok(())
            }
        }
    }
}

impl Read for Connection {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.read(buf),
            Self::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Connection {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.write(buf),
            Self::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(s) => s.flush(),
            Self::Tls(s) => s.flush(),
        }
    }
}

fn connect_tcp(addresses: &[SocketAddr], timeout: Option<Duration>) -> Result<TcpStream, HttpError> {
    if addresses.is_empty() {
        return Err(HttpError::Offline("host resolved to no addresses".into()));
    }
    let mut last = None;
    for addr in addresses {
        let res = match timeout {
            Some(t) => TcpStream::connect_timeout(addr, t),
            None => TcpStream::connect(addr),
        };
        match res {
            Ok(stream) => return Ok(stream),
            Err(err) => last = Some(err),
        }
    }
    let err = last.expect("non-empty addresses");
    Err(HttpError::Offline(err.to_string()))
}

fn write_request_body(conn: &mut Connection, head: &[u8], body: &mut RequestBody<'_>) -> io::Result<()> {
    match body {
        RequestBody::Empty => conn.write_all(head),
        RequestBody::Bytes(bytes) => match conn {
            Connection::Plain(sock) => write_both(sock, head, bytes),
            Connection::Tls(tls) if bytes.len() <= 16_384 => {
                let mut combined = Vec::with_capacity(head.len() + bytes.len());
                combined.extend_from_slice(head);
                combined.extend_from_slice(bytes);
                tls.write_all(&combined)
            }
            Connection::Tls(tls) => {
                tls.write_all(head)?;
                tls.write_all(bytes)
            }
        },
        RequestBody::Reader { reader, len } => {
            conn.write_all(head)?;
            let mut buf = [0u8; 64 * 1024];
            let mut remaining = *len;
            while remaining > 0 {
                let want = buf.len().min(usize::try_from(remaining).unwrap_or(usize::MAX));
                let n = reader.read(&mut buf[..want])?;
                if n == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "request body ended before Content-Length",
                    ));
                }
                conn.write_all(&buf[..n])?;
                remaining -= n as u64;
            }
            Ok(())
        }
    }
}

fn write_both(stream: &mut TcpStream, mut head: &[u8], mut body: &[u8]) -> io::Result<()> {
    while !head.is_empty() || !body.is_empty() {
        let written = if head.is_empty() {
            stream.write(body)
        } else if body.is_empty() {
            stream.write(head)
        } else {
            stream.write_vectored(&[IoSlice::new(head), IoSlice::new(body)])
        };
        match written {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::WriteZero, "failed writing HTTP request")),
            Ok(n) => {
                if n >= head.len() {
                    body = &body[n - head.len()..];
                    head = &[];
                } else {
                    head = &head[n..];
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn read_line_bounded<R: Read>(
    reader: &mut BufReader<R>,
    out: &mut Vec<u8>,
    max: usize,
    label: &str,
) -> io::Result<usize> {
    let mut added = 0;
    loop {
        let available = match reader.fill_buf() {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        if available.is_empty() {
            return Ok(added);
        }
        let (take, done) = match available.iter().position(|&b| b == b'\n') {
            Some(pos) => (pos + 1, true),
            None => (available.len(), false),
        };
        if out.len() + take > max {
            return Err(bad(label));
        }
        out.extend_from_slice(&available[..take]);
        reader.consume(take);
        added += take;
        if done {
            return Ok(added);
        }
    }
}

fn read_head(reader: &mut BufReader<Connection>) -> io::Result<Vec<u8>> {
    let mut head = Vec::new();
    loop {
        let before = head.len();
        if read_line_bounded(reader, &mut head, MAX_HEAD_BYTES, "HTTP response head too large")? == 0 {
            if before == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "connection closed before response head",
                ));
            }
            return Err(bad("connection closed mid-head"));
        }
        let line = &head[before..];
        if line == b"\r\n" || line == b"\n" {
            return Ok(head);
        }
    }
}

struct ParsedHead {
    minor: u8,
    status: u16,
    headers: Vec<(String, String)>,
}

fn parse_response_head(raw: &[u8]) -> io::Result<ParsedHead> {
    let text = String::from_utf8_lossy(raw);
    let mut lines = text.split('\n');
    let status_line = lines
        .next()
        .ok_or_else(|| bad("missing HTTP status line"))?
        .trim_end_matches('\r');
    let rest = status_line
        .strip_prefix("HTTP/1.")
        .ok_or_else(|| bad("unsupported HTTP version"))?;
    let mut bytes = rest.bytes();
    let minor = match bytes.next() {
        Some(b'0') => 0u8,
        Some(b'1') => 1u8,
        _ => return Err(bad("unsupported HTTP minor version")),
    };
    if bytes.next() != Some(b' ') {
        return Err(bad("malformed HTTP status line"));
    }
    let after_ver = &rest[2..];
    let code_str = after_ver.split(' ').next().unwrap_or("");
    if code_str.len() != 3 || !code_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad("malformed HTTP status code"));
    }
    let status: u16 = code_str.parse().map_err(|_| bad("malformed HTTP status code"))?;

    let mut headers = Vec::new();
    for raw_line in lines {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if headers.len() >= MAX_HEADERS {
            return Err(bad("too many HTTP response headers"));
        }
        let (name, value) = line.split_once(':').ok_or_else(|| bad("malformed HTTP header line"))?;
        if name.is_empty() || name.bytes().any(|b| b <= b' ' || b == 0x7f) {
            return Err(bad("invalid HTTP header name"));
        }
        headers.push((name.to_ascii_lowercase(), value.trim_matches([' ', '\t']).to_string()));
    }
    Ok(ParsedHead { minor, status, headers })
}

fn read_non_1xx_head(reader: &mut BufReader<Connection>) -> io::Result<ParsedHead> {
    for _ in 0..4 {
        let raw = read_head(reader)?;
        let parsed = parse_response_head(&raw)?;
        if (100..200).contains(&parsed.status) && parsed.status != 101 {
            continue;
        }
        return Ok(parsed);
    }
    Err(bad("too many informational HTTP responses"))
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

fn connection_header_has(headers: &[(String, String)], token: &str) -> bool {
    headers
        .iter()
        .filter(|(k, _)| k == "connection")
        .flat_map(|(_, v)| v.split(','))
        .any(|part| part.trim().eq_ignore_ascii_case(token))
}

enum Framing {
    Length(u64),
    Chunked { left: u64, done: bool },
    UntilClose,
}

fn determine_framing(method: &str, status: u16, headers: &[(String, String)]) -> io::Result<Framing> {
    if method == "HEAD" || (100..200).contains(&status) || status == 204 || status == 304 {
        return Ok(Framing::Length(0));
    }
    if headers
        .iter()
        .filter(|(k, _)| k == "transfer-encoding")
        .flat_map(|(_, v)| v.split(','))
        .any(|part| part.trim().eq_ignore_ascii_case("chunked"))
    {
        return Ok(Framing::Chunked { left: 0, done: false });
    }
    let mut content_len: Option<u64> = None;
    for (_, val) in headers.iter().filter(|(k, _)| k == "content-length") {
        let parsed: u64 = val.trim().parse().map_err(|_| bad("bad Content-Length header"))?;
        if let Some(prev) = content_len
            && prev != parsed
        {
            return Err(bad("conflicting Content-Length headers"));
        }
        content_len = Some(parsed);
    }
    Ok(match content_len {
        Some(len) => Framing::Length(len),
        None => Framing::UntilClose,
    })
}

pub struct RawBody {
    reader: Option<BufReader<Connection>>,
    framing: Framing,
    deadline: Option<Instant>,
    pool: Option<(PoolKey, Arc<Pool>)>,
}

impl RawBody {
    fn is_done(&self) -> bool {
        matches!(self.framing, Framing::Length(0) | Framing::Chunked { done: true, .. })
    }

    fn return_to_pool(&mut self) {
        if self.is_done()
            && let (Some((key, pool)), Some(reader)) = (self.pool.take(), self.reader.take())
            && reader.buffer().is_empty()
        {
            pool.put(key, reader);
        }
    }

    fn check_deadline(&self) -> io::Result<()> {
        let Some(dl) = self.deadline else {
            return Ok(());
        };
        let Some(rem) = dl.checked_duration_since(Instant::now()) else {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "request timed out"));
        };
        if let Some(reader) = &self.reader
            && let Connection::Plain(socket) = reader.get_ref()
        {
            let _ = socket.set_read_timeout(Some(rem));
        }
        Ok(())
    }

    fn next_chunk_size(&mut self) -> io::Result<u64> {
        let reader = self.reader.as_mut().expect("active reader");
        let mut raw = Vec::new();
        if read_line_bounded(reader, &mut raw, MAX_CHUNK_LINE_BYTES, "bad chunk size")? == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "chunk size missing"));
        }
        let line = std::str::from_utf8(&raw).map_err(|_| bad("bad chunk size"))?;
        let hex = line.trim().split(';').next().unwrap_or("");
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad("bad chunk size"));
        }
        u64::from_str_radix(hex, 16).map_err(|_| bad("bad chunk size"))
    }
}

impl Drop for RawBody {
    fn drop(&mut self) {
        self.return_to_pool();
    }
}

impl Read for RawBody {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.check_deadline()?;
        match &mut self.framing {
            Framing::UntilClose => match &mut self.reader {
                Some(reader) => reader.read(buf),
                None => Ok(0),
            },
            Framing::Length(left) => {
                if *left == 0 {
                    self.return_to_pool();
                    return Ok(0);
                }
                let want = buf.len().min(usize::try_from(*left).unwrap_or(usize::MAX));
                let n = self.reader.as_mut().expect("active reader").read(&mut buf[..want])?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "response body truncated"));
                }
                *left -= n as u64;
                if *left == 0 {
                    self.return_to_pool();
                }
                Ok(n)
            }
            Framing::Chunked { done: true, .. } => {
                self.return_to_pool();
                Ok(0)
            }
            Framing::Chunked { left, .. } if *left == 0 => {
                let size = self.next_chunk_size()?;
                if size == 0 {
                    let reader = self.reader.as_mut().expect("active reader");
                    let mut trailers = Vec::new();
                    loop {
                        let before = trailers.len();
                        if read_line_bounded(reader, &mut trailers, MAX_HEAD_BYTES, "trailers too large")? == 0 {
                            break;
                        }
                        let line = &trailers[before..];
                        if line == b"\r\n" || line == b"\n" {
                            break;
                        }
                    }
                    self.framing = Framing::Chunked { left: 0, done: true };
                    self.return_to_pool();
                    return Ok(0);
                }
                self.framing = Framing::Chunked {
                    left: size,
                    done: false,
                };
                self.read(buf)
            }
            Framing::Chunked { left, .. } => {
                let want = buf.len().min(usize::try_from(*left).unwrap_or(usize::MAX));
                let reader = self.reader.as_mut().expect("active reader");
                let n = reader.read(&mut buf[..want])?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "chunk ended early"));
                }
                *left -= n as u64;
                if *left == 0 {
                    let mut crlf = [0u8; 2];
                    reader.read_exact(&mut crlf)?;
                    if crlf != *b"\r\n" {
                        return Err(bad("bad chunk terminator"));
                    }
                }
                Ok(n)
            }
        }
    }
}

// ── Connection pool ──────────────────────────────────────────────────────────

#[derive(Clone, PartialEq, Eq)]
struct PoolKey {
    host: String,
    port: u16,
    tls: bool,
}

struct PooledEntry {
    key: PoolKey,
    idle_since: Instant,
    reader: BufReader<Connection>,
}

struct Pool {
    max_total: usize,
    max_per_host: usize,
    entries: Mutex<Vec<PooledEntry>>,
}

impl Pool {
    fn new(max_total: usize, max_per_host: usize) -> Self {
        Self {
            max_total,
            max_per_host,
            entries: Mutex::new(Vec::new()),
        }
    }

    fn take(&self, key: &PoolKey) -> Option<BufReader<Connection>> {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        guard.retain(|e| now.duration_since(e.idle_since) < POOL_IDLE_TTL);
        while let Some(pos) = guard.iter().rposition(|e| e.key == *key) {
            let entry = guard.swap_remove(pos);
            if pooled_conn_alive(&entry.reader) {
                return Some(entry.reader);
            }
        }
        None
    }

    fn put(&self, key: PoolKey, reader: BufReader<Connection>) {
        if self.max_total == 0 || self.max_per_host == 0 || !pooled_conn_alive(&reader) {
            return;
        }
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        guard.retain(|e| now.duration_since(e.idle_since) < POOL_IDLE_TTL);
        let per_host = guard.iter().filter(|e| e.key == key).count();
        if per_host >= self.max_per_host {
            if let Some(pos) = guard.iter().position(|e| e.key == key) {
                guard.remove(pos);
            } else {
                return;
            }
        }
        while guard.len() >= self.max_total {
            guard.remove(0);
        }
        guard.push(PooledEntry {
            key,
            idle_since: now,
            reader,
        });
    }
}

fn pooled_conn_alive(reader: &BufReader<Connection>) -> bool {
    if !reader.buffer().is_empty() {
        return false;
    }
    let fd = reader.get_ref().socket().as_raw_fd();
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN | libc::POLLRDHUP,
        revents: 0,
    };
    // SAFETY: `fd` is owned by `reader` for this non-blocking check.
    let ready = unsafe { libc::poll(&raw mut pfd, 1, 0) };
    if ready == 0 {
        return true;
    }
    if ready < 0 || pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL | libc::POLLRDHUP) != 0 {
        return false;
    }
    if pfd.revents & libc::POLLIN != 0 {
        let mut byte = [0u8; 1];
        // SAFETY: Non-blocking peek of one byte without consuming it.
        let n = unsafe { libc::recv(fd, byte.as_mut_ptr().cast(), 1, libc::MSG_PEEK | libc::MSG_DONTWAIT) };
        if n == 0 {
            return false;
        }
        if n > 0 {
            return matches!(reader.get_ref(), Connection::Tls(_));
        }
        return io::Error::last_os_error().kind() == io::ErrorKind::WouldBlock;
    }
    true
}

fn is_stale_reuse_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::UnexpectedEof
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
    )
}
