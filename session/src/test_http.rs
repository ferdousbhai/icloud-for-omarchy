//! Minimal stdlib `TcpListener`-based HTTP/1.1 test server for tests and fake-server examples.
//! Only compiled under `test` or `feature = "testing"`.

use std::fmt::{self, Write as _};
use std::io::{self, BufRead, BufReader, Cursor, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// HTTP request method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Delete,
    Head,
    Options,
    Patch,
    Other(String),
}

impl Method {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
            Self::Head => "HEAD",
            Self::Options => "OPTIONS",
            Self::Patch => "PATCH",
            Self::Other(s) => s.as_str(),
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "GET" => Self::Get,
            "POST" => Self::Post,
            "PUT" => Self::Put,
            "DELETE" => Self::Delete,
            "HEAD" => Self::Head,
            "OPTIONS" => Self::Options,
            "PATCH" => Self::Patch,
            other => Self::Other(other.to_string()),
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Case-insensitive HTTP header field name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderField(String);

impl HeaderField {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn equiv(&self, other: &str) -> bool {
        self.0.eq_ignore_ascii_case(other)
    }
}

impl fmt::Display for HeaderField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// HTTP header value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderValue(String);

impl HeaderValue {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for HeaderValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One HTTP header `(field, value)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub field: HeaderField,
    pub value: HeaderValue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeaderError;

impl fmt::Display for HeaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid HTTP header")
    }
}

impl std::error::Error for HeaderError {}

impl Header {
    pub fn from_bytes(field: impl AsRef<[u8]>, value: impl AsRef<[u8]>) -> Result<Self, HeaderError> {
        let field = std::str::from_utf8(field.as_ref())
            .map_err(|_| HeaderError)?
            .trim()
            .to_string();
        let value = std::str::from_utf8(value.as_ref())
            .map_err(|_| HeaderError)?
            .trim()
            .to_string();
        if field.is_empty()
            || field.bytes().any(|b| matches!(b, b'\r' | b'\n' | b':'))
            || value.bytes().any(|b| matches!(b, b'\r' | b'\n'))
        {
            return Err(HeaderError);
        }
        Ok(Self {
            field: HeaderField(field),
            value: HeaderValue(value),
        })
    }
}

impl FromStr for Header {
    type Err = HeaderError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (field, value) = s.split_once(':').ok_or(HeaderError)?;
        Self::from_bytes(field.as_bytes(), value.as_bytes())
    }
}

/// HTTP status code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusCode(pub u16);

impl From<u16> for StatusCode {
    fn from(code: u16) -> Self {
        Self(code)
    }
}

impl From<i32> for StatusCode {
    fn from(code: i32) -> Self {
        Self(code as u16)
    }
}

/// Outgoing HTTP response.
pub struct Response<R: Read> {
    status: u16,
    headers: Vec<Header>,
    reader: R,
    content_length: Option<usize>,
}

impl Response<Cursor<Vec<u8>>> {
    pub fn from_data(data: impl Into<Vec<u8>>) -> Self {
        let bytes = data.into();
        let len = bytes.len();
        Self {
            status: 200,
            headers: Vec::new(),
            reader: Cursor::new(bytes),
            content_length: Some(len),
        }
    }

    pub fn from_string(text: impl Into<String>) -> Self {
        Self::from_data(text.into().into_bytes())
    }

    pub fn empty(status: impl Into<StatusCode>) -> Self {
        Self {
            status: status.into().0,
            headers: Vec::new(),
            reader: Cursor::new(Vec::new()),
            content_length: Some(0),
        }
    }
}

impl<R: Read> Response<R> {
    pub fn new(
        status: StatusCode,
        headers: Vec<Header>,
        data: R,
        data_length: Option<usize>,
        _chunk_size: Option<usize>,
    ) -> Self {
        Self {
            status: status.0,
            headers,
            reader: data,
            content_length: data_length,
        }
    }

    pub fn with_status_code(mut self, status: impl Into<StatusCode>) -> Self {
        self.status = status.into().0;
        self
    }

    pub fn with_header(mut self, header: Header) -> Self {
        self.headers.push(header);
        self
    }

    pub fn add_header(&mut self, header: Header) {
        self.headers.push(header);
    }
}

/// Server listen address.
#[derive(Debug, Clone, Copy)]
pub struct ListenAddr(SocketAddr);

impl ListenAddr {
    pub fn to_ip(&self) -> Option<SocketAddr> {
        Some(self.0)
    }
}

impl fmt::Display for ListenAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// One received HTTP/1.1 request.
pub struct Request {
    method: Method,
    url: String,
    headers: Vec<Header>,
    body: Cursor<Vec<u8>>,
    stream: TcpStream,
}

impl Request {
    pub fn method(&self) -> &Method {
        &self.method
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn headers(&self) -> &[Header] {
        &self.headers
    }

    pub fn as_reader(&mut self) -> &mut dyn Read {
        &mut self.body
    }

    pub fn respond<R: Read>(mut self, mut response: Response<R>) -> io::Result<()> {
        let mut head = format!(
            "HTTP/1.1 {} {}\r\nconnection: close\r\n",
            response.status,
            reason(response.status)
        );
        let has_cl = response.headers.iter().any(|h| h.field.equiv("content-length"));
        let has_te = response.headers.iter().any(|h| h.field.equiv("transfer-encoding"));
        for h in &response.headers {
            let _ = write!(head, "{}: {}\r\n", h.field.as_str(), h.value.as_str());
        }
        let chunked = response.content_length.is_none() && !has_cl && !has_te;
        if let Some(len) = response.content_length
            && !has_cl
            && !has_te
        {
            let _ = write!(head, "content-length: {len}\r\n");
        } else if chunked {
            head.push_str("transfer-encoding: chunked\r\n");
        }
        head.push_str("\r\n");
        self.stream.write_all(head.as_bytes())?;

        let mut buf = [0u8; 64 * 1024];
        if chunked {
            loop {
                let n = response.reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                write!(self.stream, "{n:x}\r\n")?;
                self.stream.write_all(&buf[..n])?;
                self.stream.write_all(b"\r\n")?;
            }
            self.stream.write_all(b"0\r\n\r\n")?;
        } else {
            loop {
                let n = response.reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                self.stream.write_all(&buf[..n])?;
            }
        }
        let _ = self.stream.flush();
        Ok(())
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        412 => "Precondition Failed",
        421 => "Misdirected Request",
        429 => "Too Many Requests",
        450 => "Blocked",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

/// Loopback HTTP/1.1 test server.
pub struct Server {
    addr: SocketAddr,
    stopped: Arc<AtomicBool>,
    rx: Mutex<mpsc::Receiver<Request>>,
}

impl Server {
    pub fn http(addr: impl ToSocketAddrs) -> io::Result<Self> {
        let listener = TcpListener::bind(addr)?;
        Self::from_listener(listener, None)
    }

    pub fn from_listener(listener: TcpListener, _ssl: Option<()>) -> io::Result<Self> {
        let addr = listener.local_addr()?;
        let stopped = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let flag = stopped.clone();
        thread::Builder::new().name("icloud-test-http".into()).spawn(move || {
            for stream in listener.incoming() {
                if flag.load(Ordering::Acquire) {
                    break;
                }
                let Ok(stream) = stream else { break };
                let tx = tx.clone();
                let flag2 = flag.clone();
                thread::spawn(move || {
                    if let Ok(req) = read_request(stream)
                        && !flag2.load(Ordering::Acquire)
                    {
                        let _ = tx.send(req);
                    }
                });
            }
        })?;
        Ok(Self {
            addr,
            stopped,
            rx: Mutex::new(rx),
        })
    }

    pub fn server_addr(&self) -> ListenAddr {
        ListenAddr(self.addr)
    }

    pub fn recv(&self) -> io::Result<Request> {
        self.rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .recv()
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "server stopped"))
    }

    pub fn incoming_requests(&self) -> IncomingRequests<'_> {
        IncomingRequests { server: self }
    }

    pub fn unblock(&self) {
        if !self.stopped.swap(true, Ordering::AcqRel) {
            let _ = TcpStream::connect(self.addr);
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.unblock();
    }
}

pub struct IncomingRequests<'a> {
    server: &'a Server,
}

impl Iterator for IncomingRequests<'_> {
    type Item = Request;

    fn next(&mut self) -> Option<Request> {
        self.server.recv().ok()
    }
}

fn read_request(stream: TcpStream) -> io::Result<Request> {
    let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(READ_TIMEOUT));
    let mut reader = BufReader::new(stream.try_clone()?);

    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "empty connection"));
    }
    let trimmed = request_line.trim_end_matches(['\r', '\n']);
    let mut parts = trimmed.split_whitespace();
    let method = Method::parse(parts.next().ok_or_else(|| io::Error::other("missing method"))?);
    let url = parts
        .next()
        .ok_or_else(|| io::Error::other("missing request target"))?
        .to_string();

    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && let Ok(h) = Header::from_bytes(name.as_bytes(), value.as_bytes())
        {
            headers.push(h);
        }
    }

    let is_chunked = headers
        .iter()
        .any(|h| h.field.equiv("transfer-encoding") && h.value.as_str().to_ascii_lowercase().contains("chunked"));
    let content_length: Option<usize> = headers
        .iter()
        .find(|h| h.field.equiv("content-length"))
        .and_then(|h| h.value.as_str().trim().parse().ok());

    let mut body = Vec::new();
    if is_chunked {
        loop {
            let mut size_line = String::new();
            if reader.read_line(&mut size_line)? == 0 {
                break;
            }
            let hex = size_line.trim().split(';').next().unwrap_or("");
            let size = usize::from_str_radix(hex, 16).unwrap_or(0);
            if size == 0 {
                let mut trailer = String::new();
                while reader.read_line(&mut trailer).unwrap_or(0) > 0 {
                    if trailer == "\r\n" || trailer == "\n" {
                        break;
                    }
                    trailer.clear();
                }
                break;
            }
            let start = body.len();
            body.resize(start + size, 0);
            reader.read_exact(&mut body[start..])?;
            let mut crlf = [0u8; 2];
            let _ = reader.read_exact(&mut crlf);
        }
    } else if let Some(len) = content_length {
        body.resize(len, 0);
        reader.read_exact(&mut body)?;
    }

    Ok(Request {
        method,
        url,
        headers,
        body: Cursor::new(body),
        stream,
    })
}
