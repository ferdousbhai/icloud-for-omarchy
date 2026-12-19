//! Strict RFC 4648 Base64 encoding and decoding (standard padded and URL-safe unpadded).

use std::fmt;

const STANDARD_ENC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL_SAFE_ENC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeError(&'static str);

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for DecodeError {}

fn encode_with(input: &[u8], table: &[u8; 64], pad: bool) -> String {
    let cap = if pad {
        input.len().div_ceil(3) * 4
    } else {
        (input.len() * 4).div_ceil(3)
    };
    let mut out = String::with_capacity(cap);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(table[(b0 >> 2) as usize] as char);
        out.push(table[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(table[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else if pad {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(table[(b2 & 0x3f) as usize] as char);
        } else if pad {
            out.push('=');
        }
    }
    out
}

fn decode_byte(b: u8, url_safe: bool) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' if !url_safe => Some(62),
        b'/' if !url_safe => Some(63),
        b'-' if url_safe => Some(62),
        b'_' if url_safe => Some(63),
        _ => None,
    }
}

fn decode_with(input: &[u8], url_safe: bool, padded: bool) -> Result<Vec<u8>, DecodeError> {
    if input.is_empty() {
        return Ok(Vec::new());
    }
    let data = if padded {
        if !input.len().is_multiple_of(4) {
            return Err(DecodeError("invalid base64 length"));
        }
        if let Some(stripped) = input.strip_suffix(b"==") {
            stripped
        } else if let Some(stripped) = input.strip_suffix(b"=") {
            stripped
        } else {
            input
        }
    } else {
        input
    };

    let rem = data.len() % 4;
    if rem == 1 {
        return Err(DecodeError("invalid base64 length"));
    }

    let mut out = Vec::with_capacity((data.len() / 4) * 3 + rem.saturating_sub(1));
    let (chunks, tail) = data.as_chunks::<4>();
    for chunk in chunks {
        let a = decode_byte(chunk[0], url_safe).ok_or(DecodeError("invalid base64 byte"))?;
        let b = decode_byte(chunk[1], url_safe).ok_or(DecodeError("invalid base64 byte"))?;
        let c = decode_byte(chunk[2], url_safe).ok_or(DecodeError("invalid base64 byte"))?;
        let d = decode_byte(chunk[3], url_safe).ok_or(DecodeError("invalid base64 byte"))?;
        out.push((a << 2) | (b >> 4));
        out.push((b << 4) | (c >> 2));
        out.push((c << 6) | d);
    }

    match tail.len() {
        0 => {}
        2 => {
            let a = decode_byte(tail[0], url_safe).ok_or(DecodeError("invalid base64 byte"))?;
            let b = decode_byte(tail[1], url_safe).ok_or(DecodeError("invalid base64 byte"))?;
            if b & 0x0f != 0 {
                return Err(DecodeError("non-zero trailing bits in base64"));
            }
            out.push((a << 2) | (b >> 4));
        }
        3 => {
            let a = decode_byte(tail[0], url_safe).ok_or(DecodeError("invalid base64 byte"))?;
            let b = decode_byte(tail[1], url_safe).ok_or(DecodeError("invalid base64 byte"))?;
            let c = decode_byte(tail[2], url_safe).ok_or(DecodeError("invalid base64 byte"))?;
            if c & 0x03 != 0 {
                return Err(DecodeError("non-zero trailing bits in base64"));
            }
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
        }
        _ => unreachable!(),
    }

    Ok(out)
}

/// Standard RFC 4648 Base64 (`+`, `/`, `=` padding).
pub fn encode(input: impl AsRef<[u8]>) -> String {
    encode_with(input.as_ref(), STANDARD_ENC, true)
}

/// Strict standard RFC 4648 Base64 decode (`+`, `/`, `=` padding).
pub fn decode(input: impl AsRef<[u8]>) -> Result<Vec<u8>, DecodeError> {
    decode_with(input.as_ref(), false, true)
}

/// URL-safe RFC 4648 Base64 without padding (`-`, `_`, no `=`).
pub fn encode_url_safe_no_pad(input: impl AsRef<[u8]>) -> String {
    encode_with(input.as_ref(), URL_SAFE_ENC, false)
}

/// Strict URL-safe RFC 4648 Base64 decode without padding (`-`, `_`, no `=`).
pub fn decode_url_safe_no_pad(input: impl AsRef<[u8]>) -> Result<Vec<u8>, DecodeError> {
    decode_with(input.as_ref(), true, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc4648_vectors_and_roundtrips() {
        let cases: &[(&[u8], &str)] = &[
            (b"", ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
            (b"hunter2", "aHVudGVyMg=="),
            (&[0xfb, 0xff, 0xfe], "+//+"),
        ];
        for &(raw, b64) in cases {
            assert_eq!(encode(raw), b64);
            assert_eq!(decode(b64).unwrap(), raw);
        }

        let url_raw = &[0xfb, 0xff, 0xfe, 0x01];
        let url_enc = encode_url_safe_no_pad(url_raw);
        assert_eq!(url_enc, "-__-AQ");
        assert_eq!(decode_url_safe_no_pad(&url_enc).unwrap(), url_raw);

        // Reject invalid characters, bad padding, and non-canonical trailing bits.
        assert!(decode("Zg").is_err());
        assert!(decode("Z===").is_err());
        assert!(decode("Zh==").is_err());
        assert!(decode("====").is_err());
        assert!(decode("Zm9v!").is_err());
        assert!(decode_url_safe_no_pad("Zg==").is_err());
        assert!(decode_url_safe_no_pad("+//+").is_err());
        assert!(decode_url_safe_no_pad("A").is_err());
    }
}
