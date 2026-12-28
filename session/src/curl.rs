//! HTTPS/TLS transport backed by the system `libcurl` (`libcurl.so.4`): connects, verifies
//! the TLS certificate against the system trust store and hostname, never directly links
//! `libssl`/`libcrypto` (keeping binaries portable across OpenSSL SONAME upgrades), and
//! exposes a `Read + Write` byte stream for `http.rs` and the push WebSocket channel.

use std::ffi::{CStr, CString, c_char, c_int, c_long, c_void};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};

#[repr(C)]
struct Easy {
    _opaque: [u8; 0],
}

#[link(name = "curl")]
unsafe extern "C" {
    fn curl_global_init(flags: c_long) -> c_int;
    fn curl_easy_init() -> *mut Easy;
    fn curl_easy_setopt(easy: *mut Easy, option: c_int, ...) -> c_int;
    fn curl_easy_perform(easy: *mut Easy) -> c_int;
    fn curl_easy_getinfo(easy: *mut Easy, info: c_int, ...) -> c_int;
    fn curl_easy_recv(easy: *mut Easy, buffer: *mut c_void, length: usize, received: *mut usize) -> c_int;
    fn curl_easy_send(easy: *mut Easy, buffer: *const c_void, length: usize, sent: *mut usize) -> c_int;
    fn curl_easy_cleanup(easy: *mut Easy);
    fn curl_easy_strerror(code: c_int) -> *const c_char;
}

// Stable ABI constants from <curl/curl.h>.
const GLOBAL_DEFAULT: c_long = 3;
const OPT_SSL_VERIFYPEER: c_int = 64;
const OPT_SSL_VERIFYHOST: c_int = 81;
const OPT_HTTP_VERSION: c_int = 84;
const OPT_NOSIGNAL: c_int = 99;
const OPT_CONNECT_ONLY: c_int = 141;
const OPT_CONNECTTIMEOUT_MS: c_int = 156;
const OPT_URL: c_int = 10002;
const OPT_PROXY: c_int = 10004;
const OPT_ERRORBUFFER: c_int = 10010;
const INFO_ACTIVESOCKET: c_int = 0x500000 + 44;
const HTTP_VERSION_1_1: c_long = 2;
const E_OK: c_int = 0;
const E_COULDNT_RESOLVE_PROXY: c_int = 5;
const E_COULDNT_RESOLVE_HOST: c_int = 6;
const E_COULDNT_CONNECT: c_int = 7;
const E_OPERATION_TIMEDOUT: c_int = 28;
const E_AGAIN: c_int = 81;
const ERROR_SIZE: usize = 256;

/// Per-phase timeouts and optional overall deadline for a TLS stream.
#[derive(Clone, Copy, Default)]
pub struct Timeouts {
    pub connect: Option<Duration>,
    pub read: Option<Duration>,
    pub write: Option<Duration>,
    pub deadline: Option<Instant>,
}

impl Timeouts {
    pub(crate) fn effective(self, phase: Option<Duration>) -> io::Result<Option<Duration>> {
        let Some(dl) = self.deadline else {
            return Ok(phase);
        };
        let Some(rem) = dl.checked_duration_since(Instant::now()) else {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "request timed out"));
        };
        Ok(Some(match phase {
            Some(t) => t.min(rem),
            None => rem,
        }))
    }
}

/// Error returned when establishing a TLS connection via `libcurl`.
#[derive(Debug)]
pub enum ConnectError {
    /// DNS failed, TCP connect failed, or connect timed out (likely no network).
    Offline(String),
    /// TLS verification failure or another transport error.
    Other(String),
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Offline(m) | Self::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for ConnectError {}

/// A TLS connection established and owned by `libcurl`, exposing `Read + Write` and the
/// cloned underlying `TcpStream` for polling and timeout management.
pub struct Stream {
    easy: *mut Easy,
    said: Box<[c_char; ERROR_SIZE]>,
    socket: Option<TcpStream>,
    timeouts: Mutex<Timeouts>,
}

// The `Easy` handle is only mutated via `&mut Stream`; shared `&Stream` access only touches
// `socket` and `timeouts`.
unsafe impl Send for Stream {}
unsafe impl Sync for Stream {}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: `self.easy` was allocated by `curl_easy_init` and is cleaned up once here.
        unsafe { curl_easy_cleanup(self.easy) };
    }
}

/// Connects to `host:port` over TLS with full system certificate verification and HTTP/1.1 ALPN.
/// System proxy environment variables are explicitly disabled.
pub fn connect(host: &str, port: u16, timeouts: Timeouts) -> Result<Stream, ConnectError> {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        // SAFETY: Process-wide libcurl initialization, invoked once before any handle is created.
        unsafe { curl_global_init(GLOBAL_DEFAULT) };
    });

    // SAFETY: `curl_global_init` has completed.
    let easy = unsafe { curl_easy_init() };
    if easy.is_null() {
        return Err(ConnectError::Other(
            "TLS is unavailable: libcurl returned no handle".into(),
        ));
    }

    let mut stream = Stream {
        easy,
        said: Box::new([0; ERROR_SIZE]),
        socket: None,
        timeouts: Mutex::new(timeouts),
    };

    if host.is_empty()
        || host
            .bytes()
            .any(|b| b <= b' ' || b == 0x7f || matches!(b, b'/' | b'@' | b'?' | b'#' | b'\\'))
    {
        return Err(ConnectError::Other("invalid TLS host".into()));
    }
    let url_text = if host.contains(':') && !host.starts_with('[') {
        format!("https://[{host}]:{port}/")
    } else {
        format!("https://{host}:{port}/")
    };
    let url = CString::new(url_text).map_err(|_| ConnectError::Other("host contains NUL byte".into()))?;

    let effective_connect = timeouts
        .effective(timeouts.connect)
        .map_err(|e| ConnectError::Offline(e.to_string()))?;
    let timeout_ms = effective_connect.map_or(0, |d| c_long::try_from(d.as_millis().max(1)).unwrap_or(c_long::MAX));

    // SAFETY: Option IDs and argument types match <curl/curl.h>; `stream.said` is heap-allocated
    // and outlives `easy`; `url` and `c""` are copied by libcurl.
    let setopt_failed = unsafe {
        curl_easy_setopt(easy, OPT_ERRORBUFFER, stream.said.as_mut_ptr());
        curl_easy_setopt(easy, OPT_HTTP_VERSION, HTTP_VERSION_1_1);
        curl_easy_setopt(easy, OPT_NOSIGNAL, 1 as c_long);
        curl_easy_setopt(easy, OPT_CONNECTTIMEOUT_MS, timeout_ms);
        [
            curl_easy_setopt(easy, OPT_URL, url.as_ptr()),
            curl_easy_setopt(easy, OPT_CONNECT_ONLY, 1 as c_long),
            curl_easy_setopt(easy, OPT_SSL_VERIFYPEER, 1 as c_long),
            curl_easy_setopt(easy, OPT_SSL_VERIFYHOST, 2 as c_long),
            curl_easy_setopt(easy, OPT_PROXY, c"".as_ptr()),
        ]
        .into_iter()
        .find(|&rc| rc != E_OK)
    };
    if let Some(rc) = setopt_failed {
        return Err(ConnectError::Other(stream.message(rc)));
    }

    // SAFETY: `easy` is fully configured.
    let rc = unsafe { curl_easy_perform(easy) };
    if rc != E_OK {
        let msg = stream.message(rc);
        return Err(
            if matches!(
                rc,
                E_COULDNT_RESOLVE_PROXY | E_COULDNT_RESOLVE_HOST | E_COULDNT_CONNECT | E_OPERATION_TIMEDOUT
            ) {
                ConnectError::Offline(msg)
            } else {
                ConnectError::Other(msg)
            },
        );
    }

    let mut descriptor: c_int = -1;
    // SAFETY: `descriptor` is a valid writable `c_int` matching `CURLINFO_ACTIVESOCKET`.
    let info_rc = unsafe { curl_easy_getinfo(easy, INFO_ACTIVESOCKET, &raw mut descriptor) };
    if info_rc != E_OK || descriptor < 0 {
        return Err(ConnectError::Other("TLS is unavailable: libcurl kept no socket".into()));
    }

    // SAFETY: `descriptor` is a valid open socket owned by `easy`; cloning gives us our own fd.
    let owned = unsafe { BorrowedFd::borrow_raw(descriptor) }
        .try_clone_to_owned()
        .map_err(|e| ConnectError::Other(e.to_string()))?;
    stream.socket = Some(TcpStream::from(owned));
    Ok(stream)
}

impl Stream {
    pub fn socket(&self) -> &TcpStream {
        self.socket.as_ref().expect("connected libcurl stream holds a socket")
    }

    pub fn set_timeouts(&self, timeouts: Timeouts) {
        *self.timeouts.lock().unwrap_or_else(|e| e.into_inner()) = timeouts;
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) {
        self.timeouts.lock().unwrap_or_else(|e| e.into_inner()).read = timeout;
    }

    fn message(&self, code: c_int) -> String {
        // SAFETY: `self.said` is a NUL-terminated buffer written by libcurl (or zeroed).
        let said = unsafe { CStr::from_ptr(self.said.as_ptr()) }.to_string_lossy();
        match said.trim() {
            // SAFETY: `curl_easy_strerror` returns a static NUL-terminated C string.
            "" => unsafe { CStr::from_ptr(curl_easy_strerror(code)) }
                .to_string_lossy()
                .into_owned(),
            non_empty => non_empty.to_string(),
        }
    }

    fn error(&self, code: c_int) -> io::Error {
        let kind = if code == E_OPERATION_TIMEDOUT {
            io::ErrorKind::TimedOut
        } else {
            io::ErrorKind::Other
        };
        io::Error::new(kind, self.message(code))
    }

    fn wait(&self, events: libc::c_short, for_write: bool) -> io::Result<()> {
        let timeouts = *self.timeouts.lock().unwrap_or_else(|e| e.into_inner());
        let phase = if for_write { timeouts.write } else { timeouts.read };
        let effective = timeouts.effective(phase)?;
        let start = Instant::now();
        let mut pfd = libc::pollfd {
            fd: self.socket().as_raw_fd(),
            events,
            revents: 0,
        };
        loop {
            let ms = match effective {
                None => -1,
                Some(limit) => {
                    let Some(rem) = limit.checked_sub(start.elapsed()) else {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "timed out"));
                    };
                    c_int::try_from(rem.as_millis().max(1)).unwrap_or(c_int::MAX)
                }
            };
            pfd.revents = 0;
            // SAFETY: `pfd` points to one valid `pollfd` with a live socket fd owned by `self`.
            match unsafe { libc::poll(&raw mut pfd, 1, ms) } {
                0 => return Err(io::Error::new(io::ErrorKind::TimedOut, "timed out")),
                -1 => {
                    let err = io::Error::last_os_error();
                    if err.kind() != io::ErrorKind::Interrupted {
                        return Err(err);
                    }
                }
                _ => {
                    if pfd.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
                        return Err(io::Error::new(io::ErrorKind::BrokenPipe, "socket closed"));
                    }
                    return Ok(());
                }
            }
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        loop {
            let mut received = 0;
            self.said[0] = 0;
            // SAFETY: `self.easy` is connected and `buffer` is writable for `buffer.len()` bytes.
            match unsafe { curl_easy_recv(self.easy, buffer.as_mut_ptr().cast(), buffer.len(), &raw mut received) } {
                E_OK => return Ok(received),
                E_AGAIN => self.wait(libc::POLLIN, false)?,
                code => return Err(self.error(code)),
            }
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        loop {
            let mut sent = 0;
            self.said[0] = 0;
            // SAFETY: `self.easy` is connected and `buffer` is readable for `buffer.len()` bytes.
            match unsafe { curl_easy_send(self.easy, buffer.as_ptr().cast(), buffer.len(), &raw mut sent) } {
                E_OK => return Ok(sent),
                E_AGAIN => self.wait(libc::POLLOUT, true)?,
                code => return Err(self.error(code)),
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_rejects_invalid_hosts_before_dialing() {
        for bad in ["", "a/b", "user@host", "host?q=1", "host#frag", "bad host", "a\nb"] {
            let err = connect(bad, 443, Timeouts::default()).err().unwrap();
            assert!(matches!(err, ConnectError::Other(_)), "{bad:?}: {err}");
        }
    }
}
