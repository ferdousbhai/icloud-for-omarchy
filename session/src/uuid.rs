//! Minimal RFC 4122 UUIDv4 implementation backed by Linux `getrandom(2)`.

use std::fmt;
use std::io::Read;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Fills `buf` with cryptographically strong random bytes from the kernel CSPRNG.
pub fn random_bytes(buf: &mut [u8]) {
    let mut filled = 0;
    while filled < buf.len() {
        // SAFETY: `buf[filled..]` is a valid writable slice and `SYS_getrandom` writes at most
        // `buf.len() - filled` bytes into it. Using `libc::syscall` avoids raising the glibc
        // symbol ceiling on older rings.
        let n = unsafe {
            libc::syscall(
                libc::SYS_getrandom,
                buf.as_mut_ptr().add(filled),
                buf.len() - filled,
                0 as libc::c_uint,
            )
        };
        if n > 0 {
            filled += n as usize;
            continue;
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        let mut urandom = std::fs::File::open("/dev/urandom").expect("open /dev/urandom");
        urandom
            .read_exact(&mut buf[filled..])
            .expect("read random bytes from /dev/urandom");
        return;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError;

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid UUID")
    }
}

impl std::error::Error for ParseError {}

/// A 128-bit UUID.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Uuid([u8; 16]);

impl Uuid {
    /// Generates a random version 4 (RFC 4122) UUID.
    pub fn new_v4() -> Self {
        let mut bytes = [0u8; 16];
        random_bytes(&mut bytes);
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        Self(bytes)
    }

    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub fn from_u64_pair(high: u64, low: u64) -> Self {
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&high.to_be_bytes());
        bytes[8..].copy_from_slice(&low.to_be_bytes());
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    pub const fn as_u128(&self) -> u128 {
        u128::from_be_bytes(self.0)
    }

    /// Parses a 36-character hyphenated or 32-character simple hex UUID (case-insensitive).
    pub fn parse_str(input: &str) -> Result<Self, ParseError> {
        let hex_only: [u8; 32] = match input.as_bytes() {
            b if b.len() == 36 && b[8] == b'-' && b[13] == b'-' && b[18] == b'-' && b[23] == b'-' => {
                let mut out = [0u8; 32];
                out[0..8].copy_from_slice(&b[0..8]);
                out[8..12].copy_from_slice(&b[9..13]);
                out[12..16].copy_from_slice(&b[14..18]);
                out[16..20].copy_from_slice(&b[19..23]);
                out[20..32].copy_from_slice(&b[24..36]);
                out
            }
            b if b.len() == 32 => {
                let mut out = [0u8; 32];
                out.copy_from_slice(b);
                out
            }
            _ => return Err(ParseError),
        };
        let mut bytes = [0u8; 16];
        for (i, pair) in hex_only.as_chunks::<2>().0.iter().enumerate() {
            let hi = hex_val(pair[0]).ok_or(ParseError)?;
            let lo = hex_val(pair[1]).ok_or(ParseError)?;
            bytes[i] = (hi << 4) | lo;
        }
        Ok(Self(bytes))
    }

    pub fn hyphenated(&self) -> Hyphenated {
        Hyphenated(self.0)
    }

    pub fn simple(&self) -> Simple {
        Simple(self.0)
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";

fn fmt_hex(f: &mut fmt::Formatter<'_>, bytes: &[u8]) -> fmt::Result {
    for &b in bytes {
        let pair = [HEX_LOWER[(b >> 4) as usize], HEX_LOWER[(b & 0x0f) as usize]];
        // SAFETY: `HEX_LOWER` contains only ASCII bytes.
        f.write_str(unsafe { std::str::from_utf8_unchecked(&pair) })?;
    }
    Ok(())
}

pub struct Hyphenated([u8; 16]);

impl fmt::Display for Hyphenated {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_hex(f, &self.0[0..4])?;
        f.write_str("-")?;
        fmt_hex(f, &self.0[4..6])?;
        f.write_str("-")?;
        fmt_hex(f, &self.0[6..8])?;
        f.write_str("-")?;
        fmt_hex(f, &self.0[8..10])?;
        f.write_str("-")?;
        fmt_hex(f, &self.0[10..16])
    }
}

pub struct Simple([u8; 16]);

impl fmt::Display for Simple {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_hex(f, &self.0)
    }
}

impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.hyphenated().fmt(f)
    }
}

impl fmt::Debug for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl FromStr for Uuid {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_str(s)
    }
}

impl Serialize for Uuid {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Uuid {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse_str(&text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v4_has_correct_version_variant_and_roundtrips() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        assert_ne!(a, b);
        assert_eq!(a.as_bytes()[6] >> 4, 4);
        assert_eq!(a.as_bytes()[8] >> 6, 2);

        let text = a.to_string();
        assert_eq!(text.len(), 36);
        assert_eq!(Uuid::parse_str(&text).unwrap(), a);
        assert_eq!(Uuid::parse_str(&text.to_ascii_uppercase()).unwrap(), a);
        assert_eq!(Uuid::parse_str(&a.simple().to_string()).unwrap(), a);
        assert_eq!(a.simple().to_string().len(), 32);

        let pair = Uuid::from_u64_pair(0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210);
        assert_eq!(pair.to_string(), "01234567-89ab-cdef-fedc-ba9876543210");
        assert!(Uuid::parse_str("not-a-uuid").is_err());
    }
}
