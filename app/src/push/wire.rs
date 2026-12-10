//! The bytes of icloud.com's push channel: protocol buffers written and read by hand (the few fields used), and
//! the signed nonces that prove the connection's key. Every field number, enum value and byte layout here is
//! icloud.com's own, read from its scripts (build 2642Build35, `main.js`: the `websocketpush` package, the
//! `BatchRegisterReq` of the push registry, and the functions that sign) and checked against Apple on
//! 2026-12-06, when a connection, its token, the JWT and a registration were accepted as written here.

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use aws_lc_rs::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

// ---------- protocol buffers ----------

fn varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// A length-delimited field: bytes, a string or a message.
pub fn put_bytes(out: &mut Vec<u8>, field: u32, bytes: &[u8]) {
    varint(out, (u64::from(field) << 3) | 2);
    varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

/// A varint field.
pub fn put_int(out: &mut Vec<u8>, field: u32, v: u64) {
    varint(out, u64::from(field) << 3);
    varint(out, v);
}

/// A field as read: a varint, or length-delimited bytes. Fixed-width fields are skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Int(u64),
    Bytes(Vec<u8>),
}

/// The fields of a message, in order; `None` when the bytes are not one.
pub fn fields(mut b: &[u8]) -> Option<Vec<(u32, Value)>> {
    fn read_varint(b: &mut &[u8]) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let (&byte, rest) = b.split_first()?;
            *b = rest;
            v |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }
    let mut out = Vec::new();
    while !b.is_empty() {
        let key = read_varint(&mut b)?;
        let field = u32::try_from(key >> 3).ok()?;
        match key & 7 {
            0 => out.push((field, Value::Int(read_varint(&mut b)?))),
            2 => {
                let len = usize::try_from(read_varint(&mut b)?).ok()?;
                let bytes = b.get(..len)?.to_vec();
                b = &b[len..];
                out.push((field, Value::Bytes(bytes)));
            }
            1 => b = b.get(8..)?,
            5 => b = b.get(4..)?,
            _ => return None,
        }
    }
    Some(out)
}

/// The first varint field `field` of `fs`.
pub fn int(fs: &[(u32, Value)], field: u32) -> Option<u64> {
    fs.iter().find_map(|(f, v)| match v {
        Value::Int(i) if *f == field => Some(*i),
        _ => None,
    })
}

/// The first length-delimited field `field` of `fs`.
pub fn bytes(fs: &[(u32, Value)], field: u32) -> Option<&[u8]> {
    fs.iter().find_map(|(f, v)| match v {
        Value::Bytes(b) if *f == field => Some(b.as_slice()),
        _ => None,
    })
}

// ---------- the key and its signatures ----------

/// The connection's key: a P-256 key made for one connection, as icloud.com makes one per tab.
pub struct Key {
    pair: EcdsaKeyPair,
    rng: SystemRandom,
}

/// What a nonce is for: the connection (`ti`'s nonce, kind none) or the push registry (`Zr`'s, `pds`: 2).
#[derive(Clone, Copy)]
pub enum Purpose {
    Connect,
    Registry,
}

/// A signed nonce: the key's public half (65 bytes, uncompressed), the nonce, and the signature.
pub struct Signed {
    pub public_key: Vec<u8>,
    pub nonce: Vec<u8>,
    pub signature: Vec<u8>,
}

impl Key {
    pub fn new() -> Result<Key, String> {
        let pair =
            EcdsaKeyPair::generate(&ECDSA_P256_SHA256_ASN1_SIGNING).map_err(|_| "could not make a key".to_string())?;
        Ok(Key {
            pair,
            rng: SystemRandom::new(),
        })
    }

    /// A nonce for `purpose` at `ms` (Unix milliseconds), signed. The nonce is a version byte (0, or 1 with a
    /// purpose byte after the time), the time as 8 bytes big-endian, and 8 random bytes; the signature is ECDSA
    /// P-256 over SHA-256 of the nonce, as DER after the two bytes 1, 3.
    pub fn sign(&self, purpose: Purpose, ms: u64) -> Result<Signed, String> {
        let mut random = [0u8; 8];
        self.rng.fill(&mut random).map_err(|_| "no random bytes".to_string())?;
        let mut nonce = Vec::with_capacity(18);
        match purpose {
            Purpose::Connect => {
                nonce.push(0);
                nonce.extend_from_slice(&ms.to_be_bytes());
            }
            Purpose::Registry => {
                nonce.push(1);
                nonce.extend_from_slice(&ms.to_be_bytes());
                nonce.push(2);
            }
        }
        nonce.extend_from_slice(&random);
        let der_sig = self
            .pair
            .sign(&self.rng, &nonce)
            .map_err(|_| "could not sign".to_string())?;
        let mut signature = Vec::with_capacity(2 + der_sig.as_ref().len());
        signature.extend_from_slice(&[1, 3]);
        signature.extend_from_slice(der_sig.as_ref());
        Ok(Signed {
            public_key: self.pair.public_key().as_ref().to_vec(),
            nonce,
            signature,
        })
    }
}

// ---------- the messages ----------

/// How long a token is asked for when connecting: a day (`NewConnectionRequest.tokenExpirationSeconds`).
pub const TOKEN_SECONDS: u64 = 86_400;
/// How long a registration is asked for (`BatchRegisterReq.requestTtl`): twelve hours.
pub const REGISTRATION_SECONDS: u64 = 43_200;
/// How long the JWT that proves the token to the registry is asked for (`WebJwtRequestMessage`).
const JWT_SECONDS: u64 = 600;
/// `Topic.Client.ICLOUDCOM`.
const CLIENT_ICLOUDCOM: u64 = 5;

/// `WebClientConnectionMessage { connectionMessageV1 { publicKey, nonce, signature, newConnectionRequest } }`,
/// as the hex the connection's path ends with (`wss://websocket.push.apple.com/v2/<hex>`).
pub fn connect_path(signed: &Signed) -> String {
    let mut request = Vec::new();
    put_int(&mut request, 1, TOKEN_SECONDS);
    let mut v1 = Vec::new();
    put_bytes(&mut v1, 1, &signed.public_key);
    put_bytes(&mut v1, 2, &signed.nonce);
    put_bytes(&mut v1, 3, &signed.signature);
    put_bytes(&mut v1, 5, &request);
    let mut message = Vec::new();
    put_bytes(&mut message, 1, &v1);
    hex(&message, false)
}

pub fn hex(bytes: &[u8], upper: bool) -> String {
    const LOWER: &[u8; 16] = b"0123456789abcdef";
    const UPPER: &[u8; 16] = b"0123456789ABCDEF";
    let table = if upper { UPPER } else { LOWER };
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(table[(b >> 4) as usize] as char);
        out.push(table[(b & 0x0f) as usize] as char);
    }
    out
}

/// `WebClientToServerMessage { webFilterMessage { allowedTopics } }`: the topics this connection wants.
pub fn filter(topics: &[&str]) -> Vec<u8> {
    let mut allowed = Vec::new();
    for t in topics {
        put_bytes(&mut allowed, 1, t.as_bytes());
    }
    let mut out = Vec::new();
    put_bytes(&mut out, 3, &allowed);
    out
}

/// `WebClientToServerMessage { jwtRequestMessage { expirationDurationSeconds } }`.
pub fn jwt_request() -> Vec<u8> {
    let mut request = Vec::new();
    put_int(&mut request, 1, JWT_SECONDS);
    let mut out = Vec::new();
    put_bytes(&mut out, 7, &request);
    out
}

/// `WebClientToServerMessage { pushAcknowledgmentMessage { topic, id } }`: a push received.
pub fn ack(topic: &[u8], id: u64) -> Vec<u8> {
    let mut ack = Vec::new();
    put_bytes(&mut ack, 1, topic);
    put_int(&mut ack, 2, id);
    let mut out = Vec::new();
    put_bytes(&mut out, 2, &ack);
    out
}

/// A topic as the registry takes it: its name, and for a CloudKit container (`com.apple.icloud-container.<id>`)
/// the qualifier `<id>_P`.
pub struct Topic<'a> {
    pub name: &'a str,
    pub qualifier: &'a str,
}

/// `BatchRegisterReq`: one `UserPushTokenRegRequest` for the account `dsid`, signed in by its cookies
/// (`userAuth { icloudAuth {} }`), the token as upper-case hex, proven by the JWT and a signed nonce, for the
/// topics.
pub fn register(dsid: &str, token: &[u8], jwt: &[u8], signed: &Signed, topics: &[Topic<'_>]) -> Vec<u8> {
    let mut web_token = Vec::new();
    put_bytes(&mut web_token, 1, &signed.nonce);
    put_bytes(&mut web_token, 2, &signed.public_key);
    put_bytes(&mut web_token, 3, &signed.signature);
    put_bytes(&mut web_token, 4, jwt);
    let mut token_auth = Vec::new();
    put_bytes(&mut token_auth, 1, &web_token);
    let mut user_auth = Vec::new();
    put_bytes(&mut user_auth, 2, &[]);
    let mut user_token = Vec::new();
    put_bytes(&mut user_token, 1, dsid.as_bytes());
    put_bytes(&mut user_token, 2, &user_auth);
    put_bytes(&mut user_token, 3, hex(token, true).as_bytes());
    put_bytes(&mut user_token, 4, &token_auth);
    let mut request = Vec::new();
    put_bytes(&mut request, 1, &user_token);
    for t in topics {
        let mut topic = Vec::new();
        put_bytes(&mut topic, 1, t.name.as_bytes());
        put_bytes(&mut topic, 2, t.qualifier.as_bytes());
        put_int(&mut topic, 4, CLIENT_ICLOUDCOM);
        put_bytes(&mut request, 4, &topic);
    }
    let mut out = Vec::new();
    put_bytes(&mut out, 1, &request);
    put_int(&mut out, 2, REGISTRATION_SECONDS);
    out
}

/// What the server sends (`ServerToWebClientMessage`), the parts used.
#[derive(Debug, PartialEq, Eq)]
pub enum Incoming {
    /// `connectionResponseMessage`: the token (base64), or a status: 0 is OK, 2 a nonce whose time the server
    /// refused, with its own time in seconds.
    Connected {
        token: Option<String>,
        status: u64,
        server_seconds: Option<u64>,
    },
    /// `pushMessage`: the topic (its SHA-1, or its name), the id to acknowledge, the payload.
    Push {
        topic: Vec<u8>,
        id: Option<u64>,
        payload: Vec<u8>,
    },
    /// `jwtResponse`: status 1 is OK.
    Jwt {
        jwt: Option<Vec<u8>>,
        status: u64,
    },
    Other,
}

pub fn incoming(frame: &[u8]) -> Option<Incoming> {
    let top = fields(frame)?;
    if let Some(m) = bytes(&top, 1) {
        let f = fields(m)?;
        return Some(Incoming::Connected {
            token: bytes(&f, 1).map(|t| String::from_utf8_lossy(t).into_owned()),
            status: int(&f, 2).unwrap_or(0),
            server_seconds: int(&f, 3),
        });
    }
    if let Some(m) = bytes(&top, 2) {
        let f = fields(m)?;
        return Some(Incoming::Push {
            topic: bytes(&f, 1).unwrap_or_default().to_vec(),
            id: int(&f, 2),
            payload: bytes(&f, 4).unwrap_or_default().to_vec(),
        });
    }
    if let Some(m) = bytes(&top, 8) {
        let f = fields(m)?;
        return Some(Incoming::Jwt {
            jwt: bytes(&f, 1).map(<[u8]>::to_vec),
            status: int(&f, 2).unwrap_or(0),
        });
    }
    Some(Incoming::Other)
}

/// `BatchRegisterResp.status` (0 is SUCCESS) and `responseTtl`, the seconds the registration holds.
pub fn registered(body: &[u8]) -> Option<(u64, Option<u64>)> {
    let f = fields(body)?;
    Some((int(&f, 1).unwrap_or(0), int(&f, 4)))
}

/// SHA-1 of a topic's name: how a push names its topic.
pub fn topic_hash(name: &str) -> Vec<u8> {
    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA1_FOR_LEGACY_USE_ONLY, name.as_bytes())
        .as_ref()
        .to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};

    #[test]
    fn a_signature_verifies_and_the_nonces_are_laid_out_as_icloud_com_lays_them() {
        let key = Key::new().unwrap();
        for (purpose, len, version) in [(Purpose::Connect, 17, 0), (Purpose::Registry, 18, 1)] {
            let s = key.sign(purpose, 0x0102_0304_0506_0708).unwrap();
            assert_eq!((s.nonce.len(), s.nonce[0]), (len, version));
            assert_eq!(&s.nonce[1..9], &[1, 2, 3, 4, 5, 6, 7, 8]);
            assert_eq!(s.public_key.len(), 65);
            assert_eq!(&s.signature[..3], &[1, 3, 0x30]);
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, &s.public_key)
                .verify(&s.nonce, &s.signature[2..])
                .expect("the DER signature verifies");
        }
        // Sign enough nonces to exercise leading-zero r/s values in canonical ASN.1 DER.
        for i in 0..512u64 {
            let s = key.sign(Purpose::Connect, i).unwrap();
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, &s.public_key)
                .verify(&s.nonce, &s.signature[2..])
                .expect("every DER signature verifies");
        }
    }

    #[test]
    fn messages_read_back() {
        let mut connected = Vec::new();
        put_bytes(&mut connected, 1, b"dG9rZW4=");
        put_int(&mut connected, 2, 0);
        put_int(&mut connected, 3, 1_700_000_000);
        let mut frame = Vec::new();
        put_bytes(&mut frame, 1, &connected);
        assert_eq!(
            incoming(&frame),
            Some(Incoming::Connected {
                token: Some("dG9rZW4=".into()),
                status: 0,
                server_seconds: Some(1_700_000_000)
            })
        );
        let ack = ack(b"t", 300);
        let top = fields(&ack).unwrap();
        let inner = fields(bytes(&top, 2).unwrap()).unwrap();
        assert_eq!((bytes(&inner, 1), int(&inner, 2)), (Some(&b"t"[..]), Some(300)));
        assert_eq!(
            hex(&topic_hash("com.me.mail"), false),
            "e850b097b840ef10ce5a7ed95b171058c42cc435"
        );
        assert!(fields(&[0x0a, 5, 1]).is_none(), "a field longer than the bytes");
    }
}
