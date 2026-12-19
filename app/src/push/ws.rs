//! Minimal self-contained RFC 6455 WebSocket client (and server role for `fake_push`).
//! Works over any `Read + Write` byte stream (plain TCP or `icloud_session::curl::Stream`)
//! and preserves partial frames across `WouldBlock`/`TimedOut`.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read, Write};

use aws_lc_rs::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
use icloud_session::base64;
use icloud_session::uuid::random_bytes;

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_HEAD_BYTES: usize = 16 * 1024;
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Client,
    #[cfg(feature = "testing")]
    Server,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close,
}

#[derive(Debug)]
pub enum WsError {
    Io(io::Error),
    Protocol(String),
}

impl WsError {
    pub fn is_timeout(&self) -> bool {
        matches!(
            self,
            Self::Io(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
        )
    }
}

impl fmt::Display for WsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => fmt::Display::fmt(e, f),
            Self::Protocol(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for WsError {}

impl From<io::Error> for WsError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

pub fn accept_key(client_key: &str) -> String {
    let input = format!("{}{WS_GUID}", client_key.trim());
    base64::encode(digest(&SHA1_FOR_LEGACY_USE_ONLY, input.as_bytes()))
}

pub struct WebSocket<S> {
    stream: S,
    role: Role,
    buf: Vec<u8>,
    pos: usize,
    frag_opcode: Option<u8>,
    frag_buf: Vec<u8>,
}

impl<S: Read + Write> WebSocket<S> {
    /// Performs the RFC 6455 HTTP/1.1 Upgrade handshake as a client.
    pub fn connect(mut stream: S, host: &str, path: &str, origin: &str) -> Result<Self, WsError> {
        let mut nonce = [0u8; 16];
        random_bytes(&mut nonce);
        let key = base64::encode(nonce);
        let expected_accept = accept_key(&key);

        let request = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {host}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Origin: {origin}\r\n\
             Sec-WebSocket-Key: {key}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             \r\n"
        );
        stream.write_all(request.as_bytes())?;
        stream.flush()?;

        // Read HTTP response headers while keeping any trailing bytes in `buf` for frame decoding.
        let mut buf = Vec::with_capacity(1024);
        let mut tmp = [0u8; 1024];
        let head_end = loop {
            if let Some(pos) = find_crlf_crlf(&buf) {
                break pos + 4;
            }
            if buf.len() >= MAX_HEAD_BYTES {
                return Err(WsError::Protocol("WebSocket handshake response too large".into()));
            }
            let n = match stream.read(&mut tmp) {
                Ok(0) => {
                    return Err(WsError::Io(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "connection closed during WebSocket handshake",
                    )));
                }
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(WsError::Io(e)),
            };
            buf.extend_from_slice(&tmp[..n]);
        };

        let head_text = std::str::from_utf8(&buf[..head_end])
            .map_err(|_| WsError::Protocol("non-UTF-8 WebSocket handshake".into()))?;
        let mut lines = head_text.split("\r\n");
        let status_line = lines
            .next()
            .ok_or_else(|| WsError::Protocol("missing WebSocket status line".into()))?;
        let status_code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .ok_or_else(|| WsError::Protocol(format!("malformed WebSocket status: {status_line}")))?;
        if status_code != 101 {
            return Err(WsError::Protocol(format!(
                "WebSocket handshake refused with HTTP {status_code}"
            )));
        }

        let mut headers: HashMap<String, String> = HashMap::new();
        for line in lines {
            if line.is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        if !headers
            .get("upgrade")
            .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
        {
            return Err(WsError::Protocol("missing Upgrade: websocket header".into()));
        }
        if !headers
            .get("connection")
            .is_some_and(|v| v.split(',').any(|p| p.trim().eq_ignore_ascii_case("upgrade")))
        {
            return Err(WsError::Protocol("missing Connection: Upgrade header".into()));
        }
        if headers.get("sec-websocket-accept").map(String::as_str) != Some(expected_accept.as_str()) {
            return Err(WsError::Protocol("mismatched Sec-WebSocket-Accept header".into()));
        }

        let leftover = buf.split_off(head_end);
        Ok(Self {
            stream,
            role: Role::Client,
            buf: leftover,
            pos: 0,
            frag_opcode: None,
            frag_buf: Vec::new(),
        })
    }

    #[cfg(feature = "testing")]
    pub fn from_raw_socket(stream: S, role: Role) -> Self {
        Self {
            stream,
            role,
            buf: Vec::new(),
            pos: 0,
            frag_opcode: None,
            frag_buf: Vec::new(),
        }
    }

    pub fn get_mut(&mut self) -> &mut S {
        &mut self.stream
    }

    pub fn send(&mut self, msg: Message) -> Result<(), WsError> {
        let (opcode, payload) = match &msg {
            Message::Text(s) => (1u8, s.as_bytes()),
            Message::Binary(b) => (2u8, b.as_slice()),
            Message::Close => (8u8, &[][..]),
            Message::Ping(b) => (9u8, b.as_slice()),
            Message::Pong(b) => (10u8, b.as_slice()),
        };
        self.write_frame(opcode, payload)
    }

    pub fn close(&mut self) -> Result<(), WsError> {
        self.send(Message::Close)
    }

    fn write_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), WsError> {
        let mask_client = self.role == Role::Client;
        let mut frame = Vec::with_capacity(14 + payload.len());
        frame.push(0x80 | (opcode & 0x0f));
        let mask_bit = if mask_client { 0x80 } else { 0 };
        if payload.len() < 126 {
            frame.push(mask_bit | (payload.len() as u8));
        } else if payload.len() <= u16::MAX as usize {
            frame.push(mask_bit | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            frame.push(mask_bit | 127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        if mask_client {
            let mut key = [0u8; 4];
            random_bytes(&mut key);
            frame.extend_from_slice(&key);
            let start = frame.len();
            frame.extend_from_slice(payload);
            for (i, byte) in frame[start..].iter_mut().enumerate() {
                *byte ^= key[i & 3];
            }
        } else {
            frame.extend_from_slice(payload);
        }
        self.stream.write_all(&frame)?;
        self.stream.flush()?;
        Ok(())
    }

    fn available(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn ensure_bytes(&mut self, need: usize) -> Result<(), WsError> {
        if self.pos > 0 && (self.pos >= 8192 || self.pos == self.buf.len()) {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        let mut tmp = [0u8; 8192];
        while self.available() < need {
            match self.stream.read(&mut tmp) {
                Ok(0) => {
                    return Err(WsError::Io(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "WebSocket peer closed connection",
                    )));
                }
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(WsError::Io(e)),
            }
        }
        Ok(())
    }

    /// Reads the next complete WebSocket message. Automatically replies with Pong to Ping.
    pub fn read(&mut self) -> Result<Message, WsError> {
        loop {
            self.ensure_bytes(2)?;
            let b0 = self.buf[self.pos];
            let b1 = self.buf[self.pos + 1];
            let fin = b0 & 0x80 != 0;
            let opcode = b0 & 0x0f;
            let masked = b1 & 0x80 != 0;
            let len7 = b1 & 0x7f;

            let ext_len_bytes = match len7 {
                126 => 2,
                127 => 8,
                _ => 0,
            };
            let mask_bytes = if masked { 4 } else { 0 };
            let header_len = 2 + ext_len_bytes + mask_bytes;
            self.ensure_bytes(header_len)?;

            let payload_len: usize = match len7 {
                126 => {
                    let b: [u8; 2] = self.buf[self.pos + 2..self.pos + 4].try_into().unwrap();
                    usize::from(u16::from_be_bytes(b))
                }
                127 => {
                    let b: [u8; 8] = self.buf[self.pos + 2..self.pos + 10].try_into().unwrap();
                    usize::try_from(u64::from_be_bytes(b))
                        .map_err(|_| WsError::Protocol("WebSocket frame length overflow".into()))?
                }
                n => usize::from(n),
            };
            if payload_len > MAX_FRAME_BYTES {
                return Err(WsError::Protocol("WebSocket frame exceeds 16 MiB limit".into()));
            }
            self.ensure_bytes(header_len + payload_len)?;

            let mask_offset = self.pos + 2 + ext_len_bytes;
            let payload_start = self.pos + header_len;
            let mut payload = self.buf[payload_start..payload_start + payload_len].to_vec();
            if masked {
                let key = [
                    self.buf[mask_offset],
                    self.buf[mask_offset + 1],
                    self.buf[mask_offset + 2],
                    self.buf[mask_offset + 3],
                ];
                for (i, byte) in payload.iter_mut().enumerate() {
                    *byte ^= key[i & 3];
                }
            }
            self.pos = payload_start + payload_len;

            match opcode {
                // Control frames (may arrive interleaved between fragmented data frames).
                8 => {
                    let _ = self.write_frame(8, &[]);
                    return Ok(Message::Close);
                }
                9 => {
                    let _ = self.write_frame(10, &payload);
                    return Ok(Message::Ping(payload));
                }
                10 => return Ok(Message::Pong(payload)),
                // Data frames.
                1 | 2 => {
                    if self.frag_opcode.is_some() {
                        return Err(WsError::Protocol("unexpected new data frame mid-fragment".into()));
                    }
                    if fin {
                        return decode_data_message(opcode, payload);
                    }
                    self.frag_opcode = Some(opcode);
                    self.frag_buf = payload;
                }
                0 => {
                    let Some(orig_op) = self.frag_opcode else {
                        return Err(WsError::Protocol("unexpected continuation frame".into()));
                    };
                    if self.frag_buf.len() + payload.len() > MAX_FRAME_BYTES {
                        return Err(WsError::Protocol("fragmented WebSocket message exceeds 16 MiB".into()));
                    }
                    self.frag_buf.extend_from_slice(&payload);
                    if fin {
                        self.frag_opcode = None;
                        let full = std::mem::take(&mut self.frag_buf);
                        return decode_data_message(orig_op, full);
                    }
                }
                other => {
                    return Err(WsError::Protocol(format!("unsupported WebSocket opcode {other}")));
                }
            }
        }
    }
}

fn decode_data_message(opcode: u8, payload: Vec<u8>) -> Result<Message, WsError> {
    if opcode == 1 {
        let text = String::from_utf8(payload).map_err(|_| WsError::Protocol("non-UTF-8 text frame".into()))?;
        Ok(Message::Text(text))
    } else {
        Ok(Message::Binary(payload))
    }
}

fn find_crlf_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}
