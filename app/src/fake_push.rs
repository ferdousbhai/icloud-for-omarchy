//! A stand-in for iCloud's push channel in the apps' command-line tests (feature `testing`): the WebSocket of
//! `websocket.push.apple.com` and the push registry on one loopback port, as [`crate::push`] reaches them in mock
//! mode (`ICLOUD_PUSH_MOCK_URL`). It checks what the real service was seen to check (the connection's signed
//! nonce, a registered token), and a test sends a push with [`FakePush::push`].

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aws_lc_rs::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};
use base64::Engine;
use tungstenite::Message;
use tungstenite::protocol::{Role, WebSocket};

use crate::push::wire::{self, Value};

#[derive(Default)]
pub struct State {
    /// WebSockets opened with a nonce that verified.
    pub connections: usize,
    /// Registrations accepted: the topics of each.
    pub registrations: Vec<Vec<String>>,
    /// Pushes acknowledged, by id.
    pub acks: Vec<u64>,
    /// The registry answers this HTTP status instead.
    pub refuse: Option<u16>,
    /// Each open connection's token, and how to reach it.
    live: Vec<(Vec<u8>, Sender<Vec<u8>>)>,
    /// Tokens registered.
    registered: Vec<Vec<u8>>,
    next: u64,
}

pub struct FakePush {
    /// `http://127.0.0.1:<port>`: what `ICLOUD_PUSH_MOCK_URL` names.
    pub url: String,
    pub state: Arc<Mutex<State>>,
}

impl FakePush {
    pub fn start() -> FakePush {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = shared.clone();
                std::thread::spawn(move || serve(stream, &state));
            }
        });
        FakePush { url, state }
    }

    /// Sends a push for `topic` (its name) to every connection whose token is registered; how many.
    pub fn push(&self, topic: &str) -> usize {
        let mut st = self.state.lock().unwrap();
        st.next += 1;
        let id = st.next;
        let mut message = Vec::new();
        wire::put_bytes(&mut message, 1, &wire::topic_hash(topic));
        wire::put_int(&mut message, 2, id);
        wire::put_bytes(&mut message, 4, br#"{"aps":{"content-available":1}}"#);
        let mut frame = Vec::new();
        wire::put_bytes(&mut frame, 2, &message);
        let registered = st.registered.clone();
        st.live.retain(|(_, tx)| tx.send(Vec::new()).is_ok());
        st.live
            .iter()
            .filter(|(token, _)| registered.contains(token))
            .filter(|(_, tx)| tx.send(frame.clone()).is_ok())
            .count()
    }

    /// Waits up to `secs` seconds for `f` of the state to hold.
    pub fn wait_for(&self, secs: u64, f: impl Fn(&State) -> bool) -> bool {
        let until = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < until {
            if f(&self.state.lock().unwrap()) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }
}

fn serve(stream: TcpStream, state: &Mutex<State>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut head = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        if line == "\r\n" {
            break;
        }
        head.push(line.trim_end().to_string());
    }
    let first = head.first().cloned().unwrap_or_default();
    let headers: HashMap<String, String> = head[1..]
        .iter()
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let path = first.split(' ').nth(1).unwrap_or_default().to_string();
    if first.starts_with("GET ") && path.starts_with("/v2/") {
        socket(stream, &path[4..], &headers, state);
    } else if first.starts_with("POST ") && path.starts_with("/pds/") {
        let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
        let mut body = vec![0; len];
        reader.read_exact(&mut body).unwrap();
        let (status, answer) = register(&body, &headers, state);
        let mut out = stream;
        let _ = write!(
            out,
            "HTTP/1.1 {status} X\r\nContent-Type: application/protobuf\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            answer.len()
        );
        let _ = out.write_all(&answer);
    } else {
        let _ = (&stream).write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    }
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Whether a connection's or a registration's signed nonce verifies.
fn verifies(public_key: &[u8], nonce: &[u8], signature: &[u8]) -> bool {
    signature.len() > 2
        && signature[..2] == [1, 3]
        && UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, public_key)
            .verify(nonce, &signature[2..])
            .is_ok()
}

fn socket(mut stream: TcpStream, hex: &str, headers: &HashMap<String, String>, state: &Mutex<State>) {
    let key = headers.get("sec-websocket-key").cloned().unwrap_or_default();
    let accept = base64::engine::general_purpose::STANDARD.encode(aws_lc_rs::digest::digest(
        &aws_lc_rs::digest::SHA1_FOR_LEGACY_USE_ONLY,
        format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
    ));
    let _ = write!(
        stream,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
    let mut ws = WebSocket::from_raw_socket(stream, Role::Server, None);
    let v1 = unhex(hex)
        .and_then(|b| wire::fields(&b))
        .and_then(|f| wire::bytes(&f, 1).map(<[u8]>::to_vec))
        .and_then(|b| wire::fields(&b));
    let ok = v1.as_ref().is_some_and(|f| {
        let get = |n| wire::bytes(f, n).unwrap_or_default();
        verifies(get(1), get(2), get(3)) && wire::bytes(f, 5).is_some()
    });
    let (tx, rx): (Sender<Vec<u8>>, Receiver<Vec<u8>>) = mpsc::channel();
    let token: Vec<u8> = {
        let mut st = state.lock().unwrap();
        st.next += 1;
        let token = format!("token-{}", st.next).into_bytes();
        if ok {
            st.connections += 1;
            st.live.push((token.clone(), tx));
        }
        token
    };
    let mut connected = Vec::new();
    if ok {
        let encoded = base64::engine::general_purpose::STANDARD.encode(&token);
        wire::put_bytes(&mut connected, 1, encoded.as_bytes());
        wire::put_int(&mut connected, 2, 0);
    } else {
        wire::put_int(&mut connected, 2, 3);
    }
    let mut frame = Vec::new();
    wire::put_bytes(&mut frame, 1, &connected);
    if ws.send(Message::Binary(frame.into())).is_err() || !ok {
        return;
    }
    loop {
        while let Ok(out) = rx.try_recv() {
            if !out.is_empty() && ws.send(Message::Binary(out.into())).is_err() {
                return;
            }
        }
        match ws.read() {
            Ok(Message::Binary(frame)) => {
                let Some(top) = wire::fields(&frame) else { continue };
                if wire::bytes(&top, 7).is_some() {
                    let mut jwt = Vec::new();
                    wire::put_bytes(&mut jwt, 1, b"header.payload.signature");
                    wire::put_int(&mut jwt, 2, 1);
                    let mut out = Vec::new();
                    wire::put_bytes(&mut out, 8, &jwt);
                    if ws.send(Message::Binary(out.into())).is_err() {
                        return;
                    }
                }
                if let Some(ack) = wire::bytes(&top, 2).and_then(wire::fields)
                    && let Some(id) = wire::int(&ack, 2)
                {
                    state.lock().unwrap().acks.push(id);
                }
            }
            Ok(Message::Close(_)) => return,
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => return,
        }
    }
}

fn register(body: &[u8], headers: &HashMap<String, String>, state: &Mutex<State>) -> (u16, Vec<u8>) {
    let mut st = state.lock().unwrap();
    if let Some(status) = st.refuse {
        return (status, Vec::new());
    }
    if headers.get("x-pds-client-type").map(String::as_str) != Some("iCloudCom") {
        return (400, Vec::new());
    }
    let parsed = (|| {
        let top = wire::fields(body)?;
        let request = wire::fields(wire::bytes(&top, 1)?)?;
        let user = wire::fields(wire::bytes(&request, 1)?)?;
        let token = unhex(std::str::from_utf8(wire::bytes(&user, 3)?).ok()?)?;
        let auth = wire::fields(wire::bytes(&wire::fields(wire::bytes(&user, 4)?)?, 1)?)?;
        let signed = verifies(wire::bytes(&auth, 2)?, wire::bytes(&auth, 1)?, wire::bytes(&auth, 3)?);
        let topics: Vec<String> = request
            .iter()
            .filter_map(|(n, v)| match v {
                Value::Bytes(b) if *n == 4 => {
                    wire::fields(b).and_then(|t| wire::bytes(&t, 1).map(|n| String::from_utf8_lossy(n).into_owned()))
                }
                _ => None,
            })
            .collect();
        Some((token, signed, topics))
    })();
    let mut answer = Vec::new();
    match parsed {
        Some((token, true, topics)) if st.live.iter().any(|(t, _)| *t == token) => {
            st.registered.push(token);
            st.registrations.push(topics);
            wire::put_int(&mut answer, 1, 0);
            wire::put_int(&mut answer, 4, wire::REGISTRATION_SECONDS);
        }
        // AUTHENTICATION_FAILED
        _ => wire::put_int(&mut answer, 1, 6008),
    }
    (200, answer)
}
