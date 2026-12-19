//! Pure-Rust D-Bus 1.0 wire-protocol client and server over Unix domain sockets.
//!
//! Speaks D-Bus 1.0 with `EXTERNAL` SASL authentication, little-endian marshaling (and
//! both-endian unmarshaling), multiplexed concurrent method calls, signal subscriptions,
//! and incoming method-call serving with zero external dependencies beyond `libc`.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::thread;
use std::time::Duration;

pub const DBUS_DEST: &str = "org.freedesktop.DBus";
pub const DBUS_PATH: &str = "/org/freedesktop/DBus";
pub const DBUS_IFACE: &str = "org.freedesktop.DBus";
pub const PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";
pub const PEER_IFACE: &str = "org.freedesktop.DBus.Peer";
pub const INTROSPECT_IFACE: &str = "org.freedesktop.DBus.Introspectable";

pub const REQUEST_NAME_DO_NOT_QUEUE: u32 = 4;
pub const REQUEST_NAME_REPLY_PRIMARY_OWNER: u32 = 1;

const MSG_METHOD_CALL: u8 = 1;
const MSG_METHOD_RETURN: u8 = 2;
const MSG_ERROR: u8 = 3;
const MSG_SIGNAL: u8 = 4;

const FLAG_NO_REPLY_EXPECTED: u8 = 1;

const HDR_PATH: u8 = 1;
const HDR_INTERFACE: u8 = 2;
const HDR_MEMBER: u8 = 3;
const HDR_ERROR_NAME: u8 = 4;
const HDR_REPLY_SERIAL: u8 = 5;
const HDR_DESTINATION: u8 = 6;
const HDR_SENDER: u8 = 7;
const HDR_SIGNATURE: u8 = 8;

const MAX_HEADER_FIELDS: usize = 1024 * 1024;
const MAX_BODY_LEN: usize = 32 * 1024 * 1024;
const MAX_SIG_DEPTH: usize = 64;
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);

/// Error returned by D-Bus operations.
#[derive(Debug)]
pub enum DbusError {
    /// A D-Bus `ERROR` message returned by the bus or a peer service.
    MethodError { name: String, message: String },
    /// Underlying socket or I/O failure.
    Io(io::Error),
    /// Wire-protocol or marshaling failure.
    Protocol(String),
    /// The bus connection closed.
    Disconnected,
    /// `RequestName` reported the name is already owned.
    NameTaken,
    /// Application-level failure.
    Failure(String),
}

impl DbusError {
    pub fn method_error_name(&self) -> Option<&str> {
        match self {
            Self::MethodError { name, .. } => Some(name.as_str()),
            _ => None,
        }
    }
}

impl fmt::Display for DbusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MethodError { name, message } if message.is_empty() => write!(f, "{name}"),
            Self::MethodError { name, message } => write!(f, "{name}: {message}"),
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Protocol(m) => write!(f, "D-Bus protocol error: {m}"),
            Self::Disconnected => f.write_str("D-Bus connection closed"),
            Self::NameTaken => f.write_str("D-Bus name already taken"),
            Self::Failure(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for DbusError {}

impl From<io::Error> for DbusError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, DbusError>;

// ── D-Bus Value & Signature ──────────────────────────────────────────────────

/// A dynamically-typed D-Bus value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Byte(u8),
    Bool(bool),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F64(f64),
    Str(String),
    ObjectPath(String),
    Signature(String),
    Bytes(Vec<u8>),
    /// Homogeneous array with its element D-Bus signature (e.g. `"s"`, `"o"`).
    Array {
        elem_sig: String,
        items: Vec<Value>,
    },
    /// Dictionary `a{kv}` with key and value D-Bus signatures.
    Dict {
        key_sig: String,
        val_sig: String,
        entries: Vec<(Value, Value)>,
    },
    Struct(Vec<Value>),
    Variant(Box<Value>),
}

impl Value {
    pub fn variant(inner: Value) -> Self {
        Self::Variant(Box::new(inner))
    }

    pub fn unwrap_variant(&self) -> &Self {
        match self {
            Self::Variant(inner) => inner.unwrap_variant(),
            other => other,
        }
    }

    pub fn signature(&self) -> String {
        match self {
            Self::Byte(_) => "y".into(),
            Self::Bool(_) => "b".into(),
            Self::I16(_) => "n".into(),
            Self::U16(_) => "q".into(),
            Self::I32(_) => "i".into(),
            Self::U32(_) => "u".into(),
            Self::I64(_) => "x".into(),
            Self::U64(_) => "t".into(),
            Self::F64(_) => "d".into(),
            Self::Str(_) => "s".into(),
            Self::ObjectPath(_) => "o".into(),
            Self::Signature(_) => "g".into(),
            Self::Bytes(_) => "ay".into(),
            Self::Array { elem_sig, .. } => format!("a{elem_sig}"),
            Self::Dict { key_sig, val_sig, .. } => format!("a{{{key_sig}{val_sig}}}"),
            Self::Struct(fields) => {
                let mut s = String::from("(");
                for f in fields {
                    s.push_str(&f.signature());
                }
                s.push(')');
                s
            }
            Self::Variant(_) => "v".into(),
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self.unwrap_variant() {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_u32(&self) -> Option<u32> {
        match self.unwrap_variant() {
            Self::U32(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self.unwrap_variant() {
            Self::U64(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self.unwrap_variant() {
            Self::Str(s) | Self::ObjectPath(s) | Self::Signature(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self.unwrap_variant() {
            Self::Bytes(b) => Some(b.as_slice()),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self.unwrap_variant() {
            Self::Array { items, .. } => Some(items.as_slice()),
            _ => None,
        }
    }

    pub fn as_dict(&self) -> Option<&[(Value, Value)]> {
        match self.unwrap_variant() {
            Self::Dict { entries, .. } => Some(entries.as_slice()),
            _ => None,
        }
    }

    pub fn as_struct(&self) -> Option<&[Value]> {
        match self.unwrap_variant() {
            Self::Struct(fields) => Some(fields.as_slice()),
            _ => None,
        }
    }

    pub fn string_map(map: &HashMap<String, String>) -> Self {
        Self::Dict {
            key_sig: "s".into(),
            val_sig: "s".into(),
            entries: map
                .iter()
                .map(|(k, v)| (Self::Str(k.clone()), Self::Str(v.clone())))
                .collect(),
        }
    }

    pub fn variant_map(entries: impl IntoIterator<Item = (String, Value)>) -> Self {
        Self::Dict {
            key_sig: "s".into(),
            val_sig: "v".into(),
            entries: entries
                .into_iter()
                .map(|(k, v)| {
                    let val = match v {
                        Value::Variant(_) => v,
                        other => Value::variant(other),
                    };
                    (Self::Str(k), val)
                })
                .collect(),
        }
    }

    pub fn string_array(items: &[&str]) -> Self {
        Self::Array {
            elem_sig: "s".into(),
            items: items.iter().map(|s| Self::Str((*s).to_string())).collect(),
        }
    }

    pub fn object_path_array(items: &[String]) -> Self {
        Self::Array {
            elem_sig: "o".into(),
            items: items.iter().map(|s| Self::ObjectPath(s.clone())).collect(),
        }
    }

    pub fn to_string_map(&self) -> Result<HashMap<String, String>> {
        let entries = self
            .as_dict()
            .ok_or_else(|| DbusError::Protocol("expected a{ss} dict".into()))?;
        let mut out = HashMap::with_capacity(entries.len());
        for (k, v) in entries {
            let ks = k
                .as_str()
                .ok_or_else(|| DbusError::Protocol("expected string dict key".into()))?;
            let vs = v
                .as_str()
                .ok_or_else(|| DbusError::Protocol("expected string dict value".into()))?;
            out.insert(ks.to_string(), vs.to_string());
        }
        Ok(out)
    }

    pub fn to_variant_map(&self) -> Result<HashMap<String, Value>> {
        let entries = self
            .as_dict()
            .ok_or_else(|| DbusError::Protocol("expected a{sv} dict".into()))?;
        let mut out = HashMap::with_capacity(entries.len());
        for (k, v) in entries {
            let ks = k
                .as_str()
                .ok_or_else(|| DbusError::Protocol("expected string dict key".into()))?;
            out.insert(ks.to_string(), v.unwrap_variant().clone());
        }
        Ok(out)
    }

    pub fn to_string_vec(&self) -> Result<Vec<String>> {
        let items = self
            .as_array()
            .ok_or_else(|| DbusError::Protocol("expected string/object-path array".into()))?;
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let s = item
                .as_str()
                .ok_or_else(|| DbusError::Protocol("expected string element".into()))?;
            out.push(s.to_string());
        }
        Ok(out)
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}

impl From<u32> for Value {
    fn from(v: u32) -> Self {
        Self::U32(v)
    }
}

impl From<u64> for Value {
    fn from(v: u64) -> Self {
        Self::U64(v)
    }
}

impl From<String> for Value {
    fn from(v: String) -> Self {
        Self::Str(v)
    }
}

impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Self::Str(v.to_string())
    }
}

// ── Wire message ─────────────────────────────────────────────────────────────

/// A decoded D-Bus wire message.
#[derive(Debug, Clone)]
pub struct WireMessage {
    pub little_endian: bool,
    pub msg_type: u8,
    pub flags: u8,
    pub serial: u32,
    pub path: Option<String>,
    pub interface: Option<String>,
    pub member: Option<String>,
    pub error_name: Option<String>,
    pub reply_serial: Option<u32>,
    pub destination: Option<String>,
    pub sender: Option<String>,
    pub signature: String,
    pub body: Vec<u8>,
}

impl WireMessage {
    /// Decodes all top-level arguments in the message body according to `self.signature`.
    pub fn decode_body(&self) -> Result<Vec<Value>> {
        decode_values(&self.signature, &self.body, self.little_endian)
    }

    pub fn no_reply_expected(&self) -> bool {
        self.flags & FLAG_NO_REPLY_EXPECTED != 0
    }
}

/// Encodes a sequence of top-level D-Bus values, returning `(signature, body_bytes)`.
pub fn encode_values(values: &[Value]) -> (String, Vec<u8>) {
    let mut sig = String::new();
    let mut buf = Vec::new();
    for v in values {
        sig.push_str(&v.signature());
        write_value(&mut buf, v);
    }
    (sig, buf)
}

/// Decodes a sequence of top-level D-Bus values from `body` according to `sig`.
pub fn decode_values(sig: &str, body: &[u8], little_endian: bool) -> Result<Vec<Value>> {
    let mut reader = DbusReader::new(body, little_endian);
    let mut rem = sig.as_bytes();
    let mut out = Vec::new();
    while !rem.is_empty() {
        let (first, rest) = split_single_type(rem, 0)?;
        out.push(reader.read_value(first, 0)?);
        rem = rest;
    }
    Ok(out)
}

// ── Marshaling & unmarshaling ────────────────────────────────────────────────

fn align_up(pos: usize, align: usize) -> usize {
    if align <= 1 {
        pos
    } else {
        (pos + align - 1) & !(align - 1)
    }
}

fn pad_to(buf: &mut Vec<u8>, align: usize) {
    let target = align_up(buf.len(), align);
    buf.resize(target, 0);
}

fn type_alignment(sig: &[u8]) -> usize {
    match sig.first().copied() {
        Some(b'y' | b'g' | b'v') => 1,
        Some(b'n' | b'q') => 2,
        Some(b'b' | b'i' | b'u' | b'h' | b's' | b'o' | b'a') => 4,
        Some(b'x' | b't' | b'd' | b'(' | b'{') => 8,
        _ => 1,
    }
}

fn write_dbus_str(buf: &mut Vec<u8>, s: &str) {
    pad_to(buf, 4);
    buf.extend_from_slice(&(u32::try_from(s.len()).expect("D-Bus string fits u32")).to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
}

fn write_dbus_sig(buf: &mut Vec<u8>, s: &str) {
    buf.push(u8::try_from(s.len()).expect("D-Bus signature fits u8"));
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
}

fn write_value(buf: &mut Vec<u8>, val: &Value) {
    match val {
        Value::Byte(v) => buf.push(*v),
        Value::Bool(v) => {
            pad_to(buf, 4);
            buf.extend_from_slice(&u32::from(*v).to_le_bytes());
        }
        Value::I16(v) => {
            pad_to(buf, 2);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        Value::U16(v) => {
            pad_to(buf, 2);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        Value::I32(v) => {
            pad_to(buf, 4);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        Value::U32(v) => {
            pad_to(buf, 4);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        Value::I64(v) => {
            pad_to(buf, 8);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        Value::U64(v) => {
            pad_to(buf, 8);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        Value::F64(v) => {
            pad_to(buf, 8);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        Value::Str(s) | Value::ObjectPath(s) => write_dbus_str(buf, s),
        Value::Signature(s) => write_dbus_sig(buf, s),
        Value::Bytes(bytes) => {
            pad_to(buf, 4);
            buf.extend_from_slice(&(u32::try_from(bytes.len()).expect("byte array fits u32")).to_le_bytes());
            buf.extend_from_slice(bytes);
        }
        Value::Array { elem_sig, items } => {
            pad_to(buf, 4);
            let len_pos = buf.len();
            buf.extend_from_slice(&0u32.to_le_bytes());
            pad_to(buf, type_alignment(elem_sig.as_bytes()));
            let start = buf.len();
            for item in items {
                write_value(buf, item);
            }
            let byte_len = u32::try_from(buf.len() - start).expect("array fits u32");
            buf[len_pos..len_pos + 4].copy_from_slice(&byte_len.to_le_bytes());
        }
        Value::Dict { entries, .. } => {
            pad_to(buf, 4);
            let len_pos = buf.len();
            buf.extend_from_slice(&0u32.to_le_bytes());
            // Dict entry alignment is always 8, even when empty.
            pad_to(buf, 8);
            let start = buf.len();
            for (k, v) in entries {
                pad_to(buf, 8);
                write_value(buf, k);
                write_value(buf, v);
            }
            let byte_len = u32::try_from(buf.len() - start).expect("dict fits u32");
            buf[len_pos..len_pos + 4].copy_from_slice(&byte_len.to_le_bytes());
        }
        Value::Struct(fields) => {
            pad_to(buf, 8);
            for f in fields {
                write_value(buf, f);
            }
        }
        Value::Variant(inner) => {
            let sig = inner.signature();
            write_dbus_sig(buf, &sig);
            write_value(buf, inner);
        }
    }
}

fn write_header_field_str(fields: &mut Vec<u8>, code: u8, sig: &str, value: &str) {
    pad_to(fields, 8);
    fields.push(code);
    write_dbus_sig(fields, sig);
    if sig == "g" {
        write_dbus_sig(fields, value);
    } else {
        write_dbus_str(fields, value);
    }
}

fn write_header_field_u32(fields: &mut Vec<u8>, code: u8, value: u32) {
    pad_to(fields, 8);
    fields.push(code);
    write_dbus_sig(fields, "u");
    pad_to(fields, 4);
    fields.extend_from_slice(&value.to_le_bytes());
}

fn frame_message(msg_type: u8, flags: u8, serial: u32, fields: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + align_up(fields.len(), 8) + body.len());
    out.push(b'l');
    out.push(msg_type);
    out.push(flags);
    out.push(1);
    out.extend_from_slice(&(u32::try_from(body.len()).expect("body fits u32")).to_le_bytes());
    out.extend_from_slice(&serial.to_le_bytes());
    out.extend_from_slice(&(u32::try_from(fields.len()).expect("fields fit u32")).to_le_bytes());
    out.extend_from_slice(fields);
    pad_to(&mut out, 8);
    out.extend_from_slice(body);
    out
}

fn encode_method_call(
    serial: u32,
    dest: Option<&str>,
    path: &str,
    iface: Option<&str>,
    member: &str,
    body_sig: &str,
    body: &[u8],
) -> Vec<u8> {
    let mut fields = Vec::with_capacity(128);
    write_header_field_str(&mut fields, HDR_PATH, "o", path);
    if let Some(iface) = iface {
        write_header_field_str(&mut fields, HDR_INTERFACE, "s", iface);
    }
    write_header_field_str(&mut fields, HDR_MEMBER, "s", member);
    if let Some(dest) = dest {
        write_header_field_str(&mut fields, HDR_DESTINATION, "s", dest);
    }
    if !body_sig.is_empty() {
        write_header_field_str(&mut fields, HDR_SIGNATURE, "g", body_sig);
    }
    frame_message(MSG_METHOD_CALL, 0, serial, &fields, body)
}

fn encode_method_return(serial: u32, reply_serial: u32, dest: Option<&str>, body_sig: &str, body: &[u8]) -> Vec<u8> {
    let mut fields = Vec::with_capacity(64);
    write_header_field_u32(&mut fields, HDR_REPLY_SERIAL, reply_serial);
    if let Some(dest) = dest {
        write_header_field_str(&mut fields, HDR_DESTINATION, "s", dest);
    }
    if !body_sig.is_empty() {
        write_header_field_str(&mut fields, HDR_SIGNATURE, "g", body_sig);
    }
    frame_message(MSG_METHOD_RETURN, 0, serial, &fields, body)
}

fn encode_error_reply(serial: u32, reply_serial: u32, dest: Option<&str>, error_name: &str, message: &str) -> Vec<u8> {
    let mut fields = Vec::with_capacity(128);
    write_header_field_str(&mut fields, HDR_ERROR_NAME, "s", error_name);
    write_header_field_u32(&mut fields, HDR_REPLY_SERIAL, reply_serial);
    if let Some(dest) = dest {
        write_header_field_str(&mut fields, HDR_DESTINATION, "s", dest);
    }
    let body = if message.is_empty() {
        Vec::new()
    } else {
        write_header_field_str(&mut fields, HDR_SIGNATURE, "g", "s");
        let mut b = Vec::new();
        write_dbus_str(&mut b, message);
        b
    };
    frame_message(MSG_ERROR, 0, serial, &fields, &body)
}

fn encode_signal(
    serial: u32,
    dest: Option<&str>,
    path: &str,
    iface: &str,
    member: &str,
    body_sig: &str,
    body: &[u8],
) -> Vec<u8> {
    let mut fields = Vec::with_capacity(128);
    write_header_field_str(&mut fields, HDR_PATH, "o", path);
    write_header_field_str(&mut fields, HDR_INTERFACE, "s", iface);
    write_header_field_str(&mut fields, HDR_MEMBER, "s", member);
    if let Some(dest) = dest {
        write_header_field_str(&mut fields, HDR_DESTINATION, "s", dest);
    }
    if !body_sig.is_empty() {
        write_header_field_str(&mut fields, HDR_SIGNATURE, "g", body_sig);
    }
    frame_message(MSG_SIGNAL, 0, serial, &fields, body)
}

fn read_u32_raw(bytes: &[u8], le: bool) -> u32 {
    let arr: [u8; 4] = bytes.try_into().expect("4 bytes");
    if le {
        u32::from_le_bytes(arr)
    } else {
        u32::from_be_bytes(arr)
    }
}

fn read_message(r: &mut impl Read) -> Result<WireMessage> {
    let mut fixed = [0u8; 16];
    r.read_exact(&mut fixed)?;
    let little_endian = match fixed[0] {
        b'l' => true,
        b'B' => false,
        other => return Err(DbusError::Protocol(format!("invalid D-Bus endian byte {other}"))),
    };
    let msg_type = fixed[1];
    let flags = fixed[2];
    if fixed[3] != 1 {
        return Err(DbusError::Protocol(format!(
            "unsupported D-Bus protocol version {}",
            fixed[3]
        )));
    }
    let body_len = usize::try_from(read_u32_raw(&fixed[4..8], little_endian))
        .map_err(|_| DbusError::Protocol("body length overflow".into()))?;
    let serial = read_u32_raw(&fixed[8..12], little_endian);
    let fields_len = usize::try_from(read_u32_raw(&fixed[12..16], little_endian))
        .map_err(|_| DbusError::Protocol("header fields length overflow".into()))?;
    if fields_len > MAX_HEADER_FIELDS || body_len > MAX_BODY_LEN {
        return Err(DbusError::Protocol("D-Bus message exceeds size limit".into()));
    }
    let padded_fields = align_up(fields_len, 8);
    let mut fields_buf = vec![0u8; padded_fields];
    r.read_exact(&mut fields_buf)?;
    let mut body = vec![0u8; body_len];
    r.read_exact(&mut body)?;

    let mut path = None;
    let mut interface = None;
    let mut member = None;
    let mut error_name = None;
    let mut reply_serial = None;
    let mut destination = None;
    let mut sender = None;
    let mut signature = String::new();

    let mut reader = DbusReader::new(&fields_buf[..fields_len], little_endian);
    while reader.pos < reader.data.len() {
        reader.align(8)?;
        let code = reader.read_u8()?;
        let val = reader.read_variant(0)?;
        match code {
            HDR_PATH => path = val.as_str().map(str::to_string),
            HDR_INTERFACE => interface = val.as_str().map(str::to_string),
            HDR_MEMBER => member = val.as_str().map(str::to_string),
            HDR_ERROR_NAME => error_name = val.as_str().map(str::to_string),
            HDR_REPLY_SERIAL => reply_serial = val.as_u32(),
            HDR_DESTINATION => destination = val.as_str().map(str::to_string),
            HDR_SENDER => sender = val.as_str().map(str::to_string),
            HDR_SIGNATURE => {
                if let Some(s) = val.as_str() {
                    signature = s.to_string();
                }
            }
            _ => {}
        }
    }

    Ok(WireMessage {
        little_endian,
        msg_type,
        flags,
        serial,
        path,
        interface,
        member,
        error_name,
        reply_serial,
        destination,
        sender,
        signature,
        body,
    })
}

struct DbusReader<'a> {
    data: &'a [u8],
    pos: usize,
    le: bool,
}

impl<'a> DbusReader<'a> {
    fn new(data: &'a [u8], le: bool) -> Self {
        Self { data, pos: 0, le }
    }

    fn align(&mut self, n: usize) -> Result<()> {
        let next = align_up(self.pos, n);
        if next > self.data.len() {
            return Err(DbusError::Protocol("unexpected EOF aligning D-Bus stream".into()));
        }
        self.pos = next;
        Ok(())
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| DbusError::Protocol("D-Bus offset overflow".into()))?;
        if end > self.data.len() {
            return Err(DbusError::Protocol("unexpected EOF reading D-Bus stream".into()));
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16> {
        self.align(2)?;
        let b: [u8; 2] = self.take(2)?.try_into().expect("2 bytes");
        Ok(if self.le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    }

    fn read_i16(&mut self) -> Result<i16> {
        self.align(2)?;
        let b: [u8; 2] = self.take(2)?.try_into().expect("2 bytes");
        Ok(if self.le {
            i16::from_le_bytes(b)
        } else {
            i16::from_be_bytes(b)
        })
    }

    fn read_u32(&mut self) -> Result<u32> {
        self.align(4)?;
        let b = self.take(4)?;
        Ok(read_u32_raw(b, self.le))
    }

    fn read_i32(&mut self) -> Result<i32> {
        self.align(4)?;
        let b: [u8; 4] = self.take(4)?.try_into().expect("4 bytes");
        Ok(if self.le {
            i32::from_le_bytes(b)
        } else {
            i32::from_be_bytes(b)
        })
    }

    fn read_u64(&mut self) -> Result<u64> {
        self.align(8)?;
        let b: [u8; 8] = self.take(8)?.try_into().expect("8 bytes");
        Ok(if self.le {
            u64::from_le_bytes(b)
        } else {
            u64::from_be_bytes(b)
        })
    }

    fn read_i64(&mut self) -> Result<i64> {
        self.align(8)?;
        let b: [u8; 8] = self.take(8)?.try_into().expect("8 bytes");
        Ok(if self.le {
            i64::from_le_bytes(b)
        } else {
            i64::from_be_bytes(b)
        })
    }

    fn read_f64(&mut self) -> Result<f64> {
        self.align(8)?;
        let b: [u8; 8] = self.take(8)?.try_into().expect("8 bytes");
        Ok(if self.le {
            f64::from_le_bytes(b)
        } else {
            f64::from_be_bytes(b)
        })
    }

    fn read_string(&mut self) -> Result<String> {
        let len = usize::try_from(self.read_u32()?).map_err(|_| DbusError::Protocol("string len overflow".into()))?;
        let bytes = self.take(len)?;
        let nul = self.read_u8()?;
        if nul != 0 {
            return Err(DbusError::Protocol("missing NUL terminator in D-Bus string".into()));
        }
        std::str::from_utf8(bytes)
            .map(str::to_string)
            .map_err(|_| DbusError::Protocol("non-UTF-8 D-Bus string".into()))
    }

    fn read_sig(&mut self) -> Result<String> {
        let len = usize::from(self.read_u8()?);
        let bytes = self.take(len)?;
        let nul = self.read_u8()?;
        if nul != 0 {
            return Err(DbusError::Protocol("missing NUL terminator in D-Bus signature".into()));
        }
        std::str::from_utf8(bytes)
            .map(str::to_string)
            .map_err(|_| DbusError::Protocol("non-UTF-8 D-Bus signature".into()))
    }

    fn read_variant(&mut self, depth: usize) -> Result<Value> {
        if depth > MAX_SIG_DEPTH {
            return Err(DbusError::Protocol("D-Bus variant nesting too deep".into()));
        }
        let sig = self.read_sig()?;
        let (first, rest) = split_single_type(sig.as_bytes(), depth)?;
        if !rest.is_empty() {
            return Err(DbusError::Protocol(
                "D-Bus variant must contain a single complete type".into(),
            ));
        }
        let inner = self.read_value(first, depth + 1)?;
        Ok(Value::Variant(Box::new(inner)))
    }

    fn read_value(&mut self, sig: &[u8], depth: usize) -> Result<Value> {
        if depth > MAX_SIG_DEPTH || sig.is_empty() {
            return Err(DbusError::Protocol("invalid D-Bus type signature".into()));
        }
        match sig[0] {
            b'y' => Ok(Value::Byte(self.read_u8()?)),
            b'b' => Ok(Value::Bool(self.read_u32()? != 0)),
            b'n' => Ok(Value::I16(self.read_i16()?)),
            b'q' => Ok(Value::U16(self.read_u16()?)),
            b'i' => Ok(Value::I32(self.read_i32()?)),
            b'u' | b'h' => Ok(Value::U32(self.read_u32()?)),
            b'x' => Ok(Value::I64(self.read_i64()?)),
            b't' => Ok(Value::U64(self.read_u64()?)),
            b'd' => Ok(Value::F64(self.read_f64()?)),
            b's' => Ok(Value::Str(self.read_string()?)),
            b'o' => Ok(Value::ObjectPath(self.read_string()?)),
            b'g' => Ok(Value::Signature(self.read_sig()?)),
            b'v' => self.read_variant(depth + 1),
            b'a' => {
                let elem_sig = &sig[1..];
                if elem_sig.is_empty() {
                    return Err(DbusError::Protocol("empty D-Bus array element type".into()));
                }
                let byte_len =
                    usize::try_from(self.read_u32()?).map_err(|_| DbusError::Protocol("array len overflow".into()))?;
                let elem_align = type_alignment(elem_sig);
                self.align(elem_align)?;
                let end = self
                    .pos
                    .checked_add(byte_len)
                    .ok_or_else(|| DbusError::Protocol("D-Bus array overflow".into()))?;
                if end > self.data.len() {
                    return Err(DbusError::Protocol("D-Bus array exceeds message bounds".into()));
                }
                if elem_sig == b"y" {
                    let bytes = self.take(byte_len)?.to_vec();
                    return Ok(Value::Bytes(bytes));
                }
                if elem_sig[0] == b'{' {
                    let inner = &elem_sig[1..elem_sig.len() - 1];
                    let (key_sig, val_sig) = split_single_type(inner, depth + 1)?;
                    let mut entries = Vec::new();
                    while self.pos < end {
                        self.align(8)?;
                        let k = self.read_value(key_sig, depth + 1)?;
                        let v = self.read_value(val_sig, depth + 1)?;
                        entries.push((k, v));
                    }
                    if self.pos != end {
                        return Err(DbusError::Protocol("D-Bus dict entry overran array bounds".into()));
                    }
                    return Ok(Value::Dict {
                        key_sig: std::str::from_utf8(key_sig).unwrap_or("s").to_string(),
                        val_sig: std::str::from_utf8(val_sig).unwrap_or("v").to_string(),
                        entries,
                    });
                }
                let mut items = Vec::new();
                while self.pos < end {
                    items.push(self.read_value(elem_sig, depth + 1)?);
                }
                if self.pos != end {
                    return Err(DbusError::Protocol("D-Bus array element overran array bounds".into()));
                }
                Ok(Value::Array {
                    elem_sig: std::str::from_utf8(elem_sig).unwrap_or("s").to_string(),
                    items,
                })
            }
            b'(' => {
                self.align(8)?;
                let mut rem = &sig[1..sig.len() - 1];
                let mut fields = Vec::new();
                while !rem.is_empty() {
                    let (field_sig, rest) = split_single_type(rem, depth + 1)?;
                    fields.push(self.read_value(field_sig, depth + 1)?);
                    rem = rest;
                }
                Ok(Value::Struct(fields))
            }
            other => Err(DbusError::Protocol(format!("unsupported D-Bus type byte {other}"))),
        }
    }
}

fn split_single_type(sig: &[u8], depth: usize) -> Result<(&[u8], &[u8])> {
    if depth > MAX_SIG_DEPTH || sig.is_empty() {
        return Err(DbusError::Protocol("invalid D-Bus signature".into()));
    }
    match sig[0] {
        b'y' | b'b' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'd' | b's' | b'o' | b'g' | b'v' | b'h' => {
            Ok((&sig[..1], &sig[1..]))
        }
        b'a' => {
            let (elem, rest) = split_single_type(&sig[1..], depth + 1)?;
            Ok((&sig[..1 + elem.len()], rest))
        }
        b'(' | b'{' => {
            let close = if sig[0] == b'(' { b')' } else { b'}' };
            let mut rem = &sig[1..];
            let mut consumed = 1usize;
            while !rem.is_empty() && rem[0] != close {
                let (part, next) = split_single_type(rem, depth + 1)?;
                consumed += part.len();
                rem = next;
            }
            if rem.first().copied() != Some(close) {
                return Err(DbusError::Protocol("unterminated D-Bus container signature".into()));
            }
            consumed += 1;
            Ok((&sig[..consumed], &sig[consumed..]))
        }
        other => Err(DbusError::Protocol(format!("unknown D-Bus signature byte {other}"))),
    }
}

// ── Address parsing & Unix socket connect ────────────────────────────────────

fn percent_decode(s: &str) -> Result<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(DbusError::Protocol("malformed percent escape in D-Bus address".into()));
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                .map_err(|_| DbusError::Protocol("non-UTF-8 percent escape".into()))?;
            let byte =
                u8::from_str_radix(hex, 16).map_err(|_| DbusError::Protocol("invalid hex in D-Bus address".into()))?;
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| DbusError::Protocol("non-UTF-8 D-Bus address".into()))
}

fn connect_dbus_address(addr: &str) -> Result<UnixStream> {
    let mut last_err: Option<DbusError> = None;
    for part in addr.split(';') {
        let Some(rest) = part.strip_prefix("unix:") else {
            continue;
        };
        let mut path = None;
        let mut abstract_name = None;
        for kv in rest.split(',') {
            if let Some(v) = kv.strip_prefix("path=") {
                path = Some(percent_decode(v)?);
            } else if let Some(v) = kv.strip_prefix("abstract=") {
                abstract_name = Some(percent_decode(v)?);
            }
        }
        let connected = if let Some(p) = path {
            UnixStream::connect(Path::new(&p)).map_err(DbusError::Io)
        } else if let Some(abs) = abstract_name {
            SocketAddr::from_abstract_name(abs.as_bytes())
                .and_then(|sa| UnixStream::connect_addr(&sa))
                .map_err(DbusError::Io)
        } else {
            continue;
        };
        match connected {
            Ok(stream) => return Ok(stream),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| DbusError::Failure(format!("unsupported D-Bus address: {addr}"))))
}

fn connect_session_stream() -> Result<UnixStream> {
    if let Ok(addr) = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        && !addr.is_empty()
    {
        return connect_dbus_address(&addr);
    }
    if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR")
        && !runtime.is_empty()
    {
        let bus = Path::new(&runtime).join("bus");
        if bus.exists() {
            return Ok(UnixStream::connect(&bus)?);
        }
    }
    Err(DbusError::Failure(
        "session bus unavailable (DBUS_SESSION_BUS_ADDRESS unset and no $XDG_RUNTIME_DIR/bus)".into(),
    ))
}

fn auth_external(reader: &mut BufReader<UnixStream>) -> Result<()> {
    // SAFETY: `geteuid` has no preconditions and never fails.
    let uid = unsafe { libc::geteuid() };
    let uid_str = uid.to_string();
    let mut uid_hex = String::with_capacity(uid_str.len() * 2);
    for b in uid_str.as_bytes() {
        use std::fmt::Write as _;
        let _ = write!(uid_hex, "{b:02x}");
    }
    {
        let w = reader.get_mut();
        w.write_all(b"\0")?;
        w.write_all(format!("AUTH EXTERNAL {uid_hex}\r\n").as_bytes())?;
        w.flush()?;
    }
    let mut line = String::new();
    let n = reader.by_ref().take(4096).read_line(&mut line)?;
    if n == 0 || !line.starts_with("OK ") {
        return Err(DbusError::Failure(format!(
            "D-Bus EXTERNAL auth failed: {}",
            line.trim()
        )));
    }
    let w = reader.get_mut();
    w.write_all(b"BEGIN\r\n")?;
    w.flush()?;
    Ok(())
}

// ── Multiplexed Connection (Client + Server) ─────────────────────────────────

type PendingMap = Mutex<HashMap<u32, mpsc::SyncSender<Result<WireMessage>>>>;
type FilterFn = Box<dyn Fn(&WireMessage) -> bool + Send + Sync>;
type ObserverFn = Arc<dyn Fn(&WireMessage) + Send + Sync>;
type HandlerFn = Arc<dyn Fn(ReplyHandle, WireMessage) + Send + Sync>;

struct SignalSub {
    id: u64,
    filter: FilterFn,
    tx: mpsc::Sender<WireMessage>,
}

struct ConnInner {
    unique_name: String,
    write_stream: Mutex<UnixStream>,
    next_serial: AtomicU32,
    next_sub_id: AtomicU64,
    pending: PendingMap,
    signals: Mutex<Vec<SignalSub>>,
    observer: Mutex<Option<ObserverFn>>,
    handler: Mutex<Option<HandlerFn>>,
    on_disconnect: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    closed: AtomicBool,
}

impl ConnInner {
    fn alloc_serial(&self) -> u32 {
        loop {
            let s = self.next_serial.fetch_add(1, Ordering::Relaxed);
            if s != 0 {
                return s;
            }
        }
    }

    fn write_frame(&self, bytes: &[u8]) -> Result<()> {
        if self.closed.load(Ordering::Acquire) {
            return Err(DbusError::Disconnected);
        }
        let mut stream = self.write_stream.lock().unwrap_or_else(|e| e.into_inner());
        stream.write_all(bytes)?;
        stream.flush()?;
        Ok(())
    }

    fn shutdown(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            let stream = self.write_stream.lock().unwrap_or_else(|e| e.into_inner());
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    fn call_raw(
        &self,
        dest: Option<&str>,
        path: &str,
        iface: Option<&str>,
        member: &str,
        body_sig: &str,
        body: &[u8],
    ) -> Result<WireMessage> {
        let serial = self.alloc_serial();
        let (tx, rx) = mpsc::sync_channel(1);
        {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if self.closed.load(Ordering::Acquire) {
                return Err(DbusError::Disconnected);
            }
            pending.insert(serial, tx);
        }
        let msg = encode_method_call(serial, dest, path, iface, member, body_sig, body);
        if let Err(e) = self.write_frame(&msg) {
            self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&serial);
            return Err(e);
        }
        match rx.recv() {
            Ok(res) => res,
            Err(_) => Err(DbusError::Disconnected),
        }
    }

    fn send_reply(&self, to: &WireMessage, values: &[Value]) -> Result<()> {
        if to.no_reply_expected() {
            return Ok(());
        }
        let (sig, body) = encode_values(values);
        let serial = self.alloc_serial();
        let frame = encode_method_return(serial, to.serial, to.sender.as_deref(), &sig, &body);
        self.write_frame(&frame)
    }

    fn send_error(&self, to: &WireMessage, error_name: &str, message: &str) -> Result<()> {
        if to.no_reply_expected() {
            return Ok(());
        }
        let serial = self.alloc_serial();
        let frame = encode_error_reply(serial, to.serial, to.sender.as_deref(), error_name, message);
        self.write_frame(&frame)
    }

    fn emit_signal(&self, dest: Option<&str>, path: &str, iface: &str, member: &str, values: &[Value]) -> Result<()> {
        let (sig, body) = encode_values(values);
        let serial = self.alloc_serial();
        let frame = encode_signal(serial, dest, path, iface, member, &sig, &body);
        self.write_frame(&frame)
    }
}

/// Owned handle dropped when the last [`Connection`] clone is dropped, closing the socket so
/// the background reader thread terminates promptly without reference cycles.
struct ConnHandle {
    inner: Arc<ConnInner>,
}

impl Drop for ConnHandle {
    fn drop(&mut self) {
        self.inner.shutdown();
    }
}

/// Handle passed to an incoming method-call handler to send replies or emit signals without
/// keeping the connection alive past [`Connection::close`].
#[derive(Clone)]
pub struct ReplyHandle {
    inner: Weak<ConnInner>,
}

impl ReplyHandle {
    pub fn send_reply(&self, to: &WireMessage, values: &[Value]) {
        if let Some(inner) = self.inner.upgrade() {
            let _ = inner.send_reply(to, values);
        }
    }

    pub fn send_error(&self, to: &WireMessage, error_name: &str, message: &str) {
        if let Some(inner) = self.inner.upgrade() {
            let _ = inner.send_error(to, error_name, message);
        }
    }

    pub fn emit_signal(&self, dest: Option<&str>, path: &str, iface: &str, member: &str, values: &[Value]) {
        if let Some(inner) = self.inner.upgrade() {
            let _ = inner.emit_signal(dest, path, iface, member, values);
        }
    }
}

/// A thread-safe, cloneable D-Bus 1.0 connection supporting concurrent client calls,
/// signal subscriptions, and incoming method-call dispatch.
#[derive(Clone)]
pub struct Connection {
    handle: Arc<ConnHandle>,
}

impl Connection {
    /// Connects to the user session bus (`DBUS_SESSION_BUS_ADDRESS` or `$XDG_RUNTIME_DIR/bus`).
    pub fn session() -> Result<Self> {
        Self::from_stream(connect_session_stream()?)
    }

    /// Connects to an explicit D-Bus address (e.g. from a private test `dbus-daemon`).
    pub fn connect_address(address: &str) -> Result<Self> {
        Self::from_stream(connect_dbus_address(address)?)
    }

    fn from_stream(stream: UnixStream) -> Result<Self> {
        stream.set_read_timeout(Some(AUTH_TIMEOUT))?;
        stream.set_write_timeout(Some(AUTH_TIMEOUT))?;
        let mut reader = BufReader::new(stream);
        auth_external(&mut reader)?;

        // Send Hello synchronously on serial 1 before spawning the reader thread.
        let hello = encode_method_call(1, Some(DBUS_DEST), DBUS_PATH, Some(DBUS_IFACE), "Hello", "", &[]);
        {
            let w = reader.get_mut();
            w.write_all(&hello)?;
            w.flush()?;
        }
        let unique_name = loop {
            let reply = read_message(&mut reader)?;
            if reply.reply_serial != Some(1) {
                continue;
            }
            match reply.msg_type {
                MSG_METHOD_RETURN => {
                    let vals = reply.decode_body()?;
                    let name = vals
                        .first()
                        .and_then(Value::as_str)
                        .ok_or_else(|| DbusError::Protocol("Hello reply missing unique name".into()))?;
                    break name.to_string();
                }
                MSG_ERROR => return Err(message_to_error(&reply)),
                _ => {}
            }
        };

        reader.get_ref().set_read_timeout(None)?;
        reader.get_ref().set_write_timeout(None)?;
        let write_stream = reader.get_ref().try_clone()?;

        let inner = Arc::new(ConnInner {
            unique_name,
            write_stream: Mutex::new(write_stream),
            next_serial: AtomicU32::new(2),
            next_sub_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            signals: Mutex::new(Vec::new()),
            observer: Mutex::new(None),
            handler: Mutex::new(None),
            on_disconnect: Mutex::new(None),
            closed: AtomicBool::new(false),
        });

        let reader_inner = inner.clone();
        thread::Builder::new()
            .name("icloud-dbus-read".into())
            .spawn(move || reader_loop(reader, reader_inner))
            .map_err(DbusError::Io)?;

        Ok(Self {
            handle: Arc::new(ConnHandle { inner }),
        })
    }

    pub fn unique_name(&self) -> &str {
        &self.handle.inner.unique_name
    }

    /// Explicitly shuts down the bus connection, waking all waiters and signal subscribers.
    pub fn close(&self) {
        self.handle.inner.shutdown();
    }

    /// Registers an observer called synchronously on the reader thread for every incoming
    /// `METHOD_CALL` in exact wire arrival order (before method dispatch or `Peer.Ping`).
    pub fn set_observer(&self, observer: impl Fn(&WireMessage) + Send + Sync + 'static) {
        *self.handle.inner.observer.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(observer));
    }

    /// Registers the handler for incoming `METHOD_CALL` messages (other than `Peer.Ping`).
    pub fn set_handler(&self, handler: impl Fn(ReplyHandle, WireMessage) + Send + Sync + 'static) {
        *self.handle.inner.handler.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(handler));
    }

    /// Registers a callback invoked if the bus closes unexpectedly (not via `close()`).
    pub fn set_on_disconnect(&self, f: impl FnOnce() + Send + 'static) {
        *self
            .handle
            .inner
            .on_disconnect
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Box::new(f));
    }

    /// Calls a D-Bus method and returns the decoded reply values.
    pub fn call_method(
        &self,
        dest: Option<&str>,
        path: &str,
        iface: Option<&str>,
        member: &str,
        args: &[Value],
    ) -> Result<Vec<Value>> {
        let (sig, body) = encode_values(args);
        let reply = self.handle.inner.call_raw(dest, path, iface, member, &sig, &body)?;
        reply.decode_body()
    }

    /// Emits a D-Bus signal.
    pub fn emit_signal(&self, dest: Option<&str>, path: &str, iface: &str, member: &str, args: &[Value]) -> Result<()> {
        self.handle.inner.emit_signal(dest, path, iface, member, args)
    }

    /// Requests a well-known bus name (`flags`, e.g. [`REQUEST_NAME_DO_NOT_QUEUE`]).
    pub fn request_name(&self, name: &str, flags: u32) -> Result<u32> {
        let reply = self.call_method(
            Some(DBUS_DEST),
            DBUS_PATH,
            Some(DBUS_IFACE),
            "RequestName",
            &[Value::Str(name.to_string()), Value::U32(flags)],
        )?;
        reply
            .first()
            .and_then(Value::as_u32)
            .ok_or_else(|| DbusError::Protocol("RequestName reply missing u32".into()))
    }

    /// Releases a well-known bus name.
    pub fn release_name(&self, name: &str) -> Result<u32> {
        let reply = self.call_method(
            Some(DBUS_DEST),
            DBUS_PATH,
            Some(DBUS_IFACE),
            "ReleaseName",
            &[Value::Str(name.to_string())],
        )?;
        reply
            .first()
            .and_then(Value::as_u32)
            .ok_or_else(|| DbusError::Protocol("ReleaseName reply missing u32".into()))
    }

    /// Queries `org.freedesktop.DBus.NameHasOwner`.
    pub fn name_has_owner(&self, name: &str) -> Result<bool> {
        let reply = self.call_method(
            Some(DBUS_DEST),
            DBUS_PATH,
            Some(DBUS_IFACE),
            "NameHasOwner",
            &[Value::Str(name.to_string())],
        )?;
        reply
            .first()
            .and_then(Value::as_bool)
            .ok_or_else(|| DbusError::Protocol("NameHasOwner reply missing bool".into()))
    }

    /// Queries `org.freedesktop.DBus.GetNameOwner`.
    pub fn get_name_owner(&self, name: &str) -> Result<String> {
        let reply = self.call_method(
            Some(DBUS_DEST),
            DBUS_PATH,
            Some(DBUS_IFACE),
            "GetNameOwner",
            &[Value::Str(name.to_string())],
        )?;
        reply
            .first()
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| DbusError::Protocol("GetNameOwner reply missing string".into()))
    }

    /// Queries `org.freedesktop.DBus.GetConnectionUnixProcessID`.
    pub fn get_connection_unix_process_id(&self, name: &str) -> Result<u32> {
        let reply = self.call_method(
            Some(DBUS_DEST),
            DBUS_PATH,
            Some(DBUS_IFACE),
            "GetConnectionUnixProcessID",
            &[Value::Str(name.to_string())],
        )?;
        reply
            .first()
            .and_then(Value::as_u32)
            .ok_or_else(|| DbusError::Protocol("GetConnectionUnixProcessID reply missing u32".into()))
    }

    /// Subscribes to signals matching the given D-Bus match rules and local filter predicate.
    /// Installs the local subscriber *before* `AddMatch` so no matching signal is missed.
    pub fn subscribe(
        &self,
        match_rules: &[String],
        filter: impl Fn(&WireMessage) -> bool + Send + Sync + 'static,
    ) -> Result<SignalSubscription> {
        let (tx, rx) = mpsc::channel();
        let id = self.handle.inner.next_sub_id.fetch_add(1, Ordering::Relaxed);
        self.handle
            .inner
            .signals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(SignalSub {
                id,
                filter: Box::new(filter),
                tx,
            });
        let mut added = Vec::with_capacity(match_rules.len());
        for rule in match_rules {
            if let Err(e) = self.call_method(
                Some(DBUS_DEST),
                DBUS_PATH,
                Some(DBUS_IFACE),
                "AddMatch",
                &[Value::Str(rule.clone())],
            ) {
                self.handle
                    .inner
                    .signals
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|s| s.id != id);
                for r in added {
                    let _ = self.call_method(
                        Some(DBUS_DEST),
                        DBUS_PATH,
                        Some(DBUS_IFACE),
                        "RemoveMatch",
                        &[Value::Str(r)],
                    );
                }
                return Err(e);
            }
            added.push(rule.clone());
        }
        Ok(SignalSubscription {
            conn: self.clone(),
            id,
            rules: added,
            rx,
        })
    }
}

/// Active D-Bus signal subscription; unregisters its filter and removes match rules on drop.
pub struct SignalSubscription {
    conn: Connection,
    id: u64,
    rules: Vec<String>,
    rx: mpsc::Receiver<WireMessage>,
}

impl SignalSubscription {
    pub fn recv(&self) -> Option<WireMessage> {
        self.rx.recv().ok()
    }
}

impl Drop for SignalSubscription {
    fn drop(&mut self) {
        self.conn
            .handle
            .inner
            .signals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|s| s.id != self.id);
        if !self.conn.handle.inner.closed.load(Ordering::Acquire) {
            for rule in &self.rules {
                let _ = self.conn.call_method(
                    Some(DBUS_DEST),
                    DBUS_PATH,
                    Some(DBUS_IFACE),
                    "RemoveMatch",
                    &[Value::Str(rule.clone())],
                );
            }
        }
    }
}

fn message_to_error(msg: &WireMessage) -> DbusError {
    let message = if msg.signature.starts_with('s') {
        DbusReader::new(&msg.body, msg.little_endian)
            .read_string()
            .unwrap_or_default()
    } else {
        String::new()
    };
    DbusError::MethodError {
        name: msg
            .error_name
            .clone()
            .unwrap_or_else(|| "org.freedesktop.DBus.Error.Failed".into()),
        message,
    }
}

fn reader_loop(mut reader: BufReader<UnixStream>, inner: Arc<ConnInner>) {
    while let Ok(msg) = read_message(&mut reader) {
        match msg.msg_type {
            MSG_METHOD_RETURN => {
                if let Some(serial) = msg.reply_serial
                    && let Some(tx) = inner.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&serial)
                {
                    let _ = tx.send(Ok(msg));
                }
            }
            MSG_ERROR => {
                if let Some(serial) = msg.reply_serial
                    && let Some(tx) = inner.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&serial)
                {
                    let _ = tx.send(Err(message_to_error(&msg)));
                }
            }
            MSG_SIGNAL => {
                let mut subs = inner.signals.lock().unwrap_or_else(|e| e.into_inner());
                subs.retain(|sub| {
                    if (sub.filter)(&msg) {
                        sub.tx.send(msg.clone()).is_ok()
                    } else {
                        true
                    }
                });
            }
            MSG_METHOD_CALL => {
                if let Some(obs) = inner.observer.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                    obs(&msg);
                }
                if msg.interface.as_deref() == Some(PEER_IFACE) {
                    match msg.member.as_deref() {
                        Some("Ping") => {
                            let _ = inner.send_reply(&msg, &[]);
                            continue;
                        }
                        Some("GetMachineId") => {
                            let id = std::fs::read_to_string("/etc/machine-id")
                                .map(|s| s.trim().to_string())
                                .unwrap_or_default();
                            let _ = inner.send_reply(&msg, &[Value::Str(id)]);
                            continue;
                        }
                        _ => {}
                    }
                }
                if let Some(handler) = inner.handler.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                    let reply = ReplyHandle {
                        inner: Arc::downgrade(&inner),
                    };
                    handler(reply, msg);
                } else {
                    let _ = inner.send_error(
                        &msg,
                        "org.freedesktop.DBus.Error.UnknownMethod",
                        "no handler registered",
                    );
                }
            }
            _ => {}
        }
    }

    let intentional = inner.closed.swap(true, Ordering::AcqRel);
    let pending = std::mem::take(&mut *inner.pending.lock().unwrap_or_else(|e| e.into_inner()));
    for (_, tx) in pending {
        let _ = tx.send(Err(DbusError::Disconnected));
    }
    inner.signals.lock().unwrap_or_else(|e| e.into_inner()).clear();
    if !intentional && let Some(cb) = inner.on_disconnect.lock().unwrap_or_else(|e| e.into_inner()).take() {
        cb();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_roundtrip_handles_dicts_variants_empty_arrays_and_structs() {
        let mut map = HashMap::new();
        map.insert("a".into(), "1".into());
        map.insert("b".into(), "two".into());
        let values = vec![
            Value::Str("cookie=1".into()),
            Value::string_map(&map),
            Value::variant_map([
                ("SignedIn".into(), Value::Bool(true)),
                ("ExpiresAt".into(), Value::U64(1_800_000_000)),
                ("EmptyPaths".into(), Value::object_path_array(&[])),
            ]),
            Value::Array {
                elem_sig: "s".into(),
                items: vec![],
            },
            Value::Dict {
                key_sig: "s".into(),
                val_sig: "v".into(),
                entries: vec![],
            },
            Value::Struct(vec![
                Value::ObjectPath("/org/freedesktop/secrets/session/s1".into()),
                Value::Bytes(vec![]),
                Value::Bytes(b"base64:YWJj".to_vec()),
                Value::Str("text/plain".into()),
            ]),
        ];
        let (sig, body) = encode_values(&values);
        assert_eq!(sig, "sa{ss}a{sv}asa{sv}(oayays)");
        let decoded = decode_values(&sig, &body, true).unwrap();
        assert_eq!(decoded.len(), values.len());
        assert_eq!(decoded[0].as_str(), Some("cookie=1"));
        assert_eq!(decoded[1].to_string_map().unwrap(), map);
        let props = decoded[2].to_variant_map().unwrap();
        assert_eq!(props["SignedIn"].as_bool(), Some(true));
        assert_eq!(props["ExpiresAt"].as_u64(), Some(1_800_000_000));
        assert!(props["EmptyPaths"].to_string_vec().unwrap().is_empty());
        assert!(decoded[3].to_string_vec().unwrap().is_empty());
        assert!(decoded[4].to_variant_map().unwrap().is_empty());
        let secret = decoded[5].as_struct().unwrap();
        assert_eq!(secret[0].as_str(), Some("/org/freedesktop/secrets/session/s1"));
        assert_eq!(secret[2].as_bytes(), Some(&b"base64:YWJj"[..]));
    }

    #[test]
    fn error_and_method_frames_roundtrip() {
        let frame = encode_error_reply(7, 3, Some(":1.2"), "io.test.Error.Denied", "nope");
        let msg = read_message(&mut frame.as_slice()).unwrap();
        assert_eq!(msg.msg_type, MSG_ERROR);
        assert_eq!(msg.serial, 7);
        assert_eq!(msg.reply_serial, Some(3));
        assert_eq!(msg.destination.as_deref(), Some(":1.2"));
        assert_eq!(msg.error_name.as_deref(), Some("io.test.Error.Denied"));
        let err = message_to_error(&msg);
        assert!(matches!(
            err,
            DbusError::MethodError { ref name, ref message } if name == "io.test.Error.Denied" && message == "nope"
        ));
    }
}
