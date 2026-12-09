//! Apple's binary property list (`bplist00`), read only: iCloud Photos sends
//! a photo's place (`locationEnc`) and keywords (`keywordsEnc`) as one,
//! base64 in the record. Small on purpose: the values those two hold
//! (numbers, strings, arrays, dictionaries), and nothing that writes.
//!
//! The layout: `bplist00`, the objects, a table of their offsets, and a
//! 32-byte trailer naming the sizes of an offset and of an object reference,
//! the number of objects, the top one and where the table starts. Everything
//! read from the file is checked against its length; a list that refers to
//! itself is refused by depth, and one that names an object over and over by
//! the number of objects read. A list over [`INPUT_MAX`] is not read, and one
//! whose strings come to more than [`DECODED_MAX`] (counted each time one is
//! named) is refused: the item is then without what it said.

/// A value of a property list. A date is its seconds since 2001, as a real;
/// what this module's callers do not read (data, UIDs, sets) is `Other`.
#[derive(Debug, Clone, PartialEq)]
pub enum Plist {
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    String(String),
    Array(Vec<Plist>),
    Dict(Vec<(String, Plist)>),
    Other,
}

impl Plist {
    /// The value under `key` of a dictionary.
    pub fn get(&self, key: &str) -> Option<&Plist> {
        match self {
            Plist::Dict(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// A number, whole or real.
    pub fn number(&self) -> Option<f64> {
        match self {
            Plist::Int(n) => Some(*n as f64),
            Plist::Real(x) => Some(*x),
            _ => None,
        }
    }
}

/// Lists inside lists, at most: the ones read here are two deep.
const DEPTH: usize = 16;
/// Objects in one list, at most (a photo's place has ten, its keywords a few).
const OBJECTS: usize = 4096;
/// The longest list read, and the most its strings may come to in all: a
/// photo's place is some 200 bytes, its keywords as many as were typed.
pub const INPUT_MAX: usize = 64 << 10;
const DECODED_MAX: usize = 64 << 10;

struct Reader<'a> {
    bytes: &'a [u8],
    offset_size: usize,
    ref_size: usize,
    objects: usize,
    table: usize,
    /// Objects still to be read: a list made to name one object many times over ends here.
    left: std::cell::Cell<usize>,
    /// Bytes of strings still to be made, for the same list.
    text_left: std::cell::Cell<usize>,
}

/// The top value of a binary property list, or `None` when `bytes` is not one.
pub fn parse(bytes: &[u8]) -> Option<Plist> {
    if !bytes.starts_with(b"bplist0") || bytes.len() < 8 + 32 || bytes.len() > INPUT_MAX {
        return None;
    }
    let trailer = &bytes[bytes.len() - 32..];
    let be = |b: &[u8]| b.iter().fold(0usize, |n, &x| (n << 8) | x as usize);
    let reader = Reader {
        bytes,
        offset_size: trailer[6] as usize,
        ref_size: trailer[7] as usize,
        objects: be(&trailer[8..16]),
        table: be(&trailer[24..32]),
        left: std::cell::Cell::new(OBJECTS),
        text_left: std::cell::Cell::new(DECODED_MAX),
    };
    let sizes = |n: usize| (1..=8).contains(&n);
    if !sizes(reader.offset_size) || !sizes(reader.ref_size) || reader.objects > OBJECTS {
        return None;
    }
    reader.object(be(&trailer[16..24]), 0)
}

impl Reader<'_> {
    fn uint(&self, at: usize, size: usize) -> Option<usize> {
        let b = self.bytes.get(at..at.checked_add(size)?)?;
        Some(b.iter().fold(0usize, |n, &x| (n << 8) | x as usize))
    }

    /// The low four bits of a marker are a length; 15 means an integer object follows with it.
    fn length(&self, at: usize, low: u8) -> Option<(usize, usize)> {
        if low != 0x0f {
            return Some((low as usize, at + 1));
        }
        let marker = *self.bytes.get(at + 1)?;
        if marker >> 4 != 1 {
            return None;
        }
        let size = 1usize << (marker & 0x0f);
        if size > 8 {
            return None;
        }
        Some((self.uint(at + 2, size)?, at + 2 + size))
    }

    /// `text`, if the list's strings may still come to that much.
    fn spend(&self, text: String) -> Option<Plist> {
        self.text_left.set(self.text_left.get().checked_sub(text.len())?);
        Some(Plist::String(text))
    }

    fn reference(&self, at: usize, i: usize, depth: usize) -> Option<Plist> {
        self.object(
            self.uint(at.checked_add(i.checked_mul(self.ref_size)?)?, self.ref_size)?,
            depth + 1,
        )
    }

    fn object(&self, index: usize, depth: usize) -> Option<Plist> {
        if index >= self.objects || depth > DEPTH {
            return None;
        }
        self.left.set(self.left.get().checked_sub(1)?);
        let at = self.uint(
            self.table.checked_add(index.checked_mul(self.offset_size)?)?,
            self.offset_size,
        )?;
        let marker = *self.bytes.get(at)?;
        let low = marker & 0x0f;
        Some(match marker >> 4 {
            0x0 => match low {
                0x8 => Plist::Bool(false),
                0x9 => Plist::Bool(true),
                _ => Plist::Null,
            },
            0x1 => {
                let size = 1usize << low;
                let b = self.bytes.get(at + 1..(at + 1).checked_add(size)?)?;
                match size {
                    // One, two and four bytes are unsigned; eight are signed.
                    1 | 2 | 4 => Plist::Int(b.iter().fold(0i64, |n, &x| (n << 8) | x as i64)),
                    8 => Plist::Int(i64::from_be_bytes(b.try_into().ok()?)),
                    _ => Plist::Other,
                }
            }
            0x2 | 0x3 => {
                let size = if marker >> 4 == 0x3 { 8 } else { 1usize << low };
                let b = self.bytes.get(at + 1..(at + 1).checked_add(size)?)?;
                match size {
                    4 => Plist::Real(f32::from_be_bytes(b.try_into().ok()?) as f64),
                    8 => Plist::Real(f64::from_be_bytes(b.try_into().ok()?)),
                    _ => Plist::Other,
                }
            }
            0x5 => {
                let (n, start) = self.length(at, low)?;
                let b = self.bytes.get(start..start.checked_add(n)?)?;
                self.spend(b.iter().map(|&c| c as char).collect())?
            }
            0x6 => {
                let (n, start) = self.length(at, low)?;
                let b = self.bytes.get(start..start.checked_add(n.checked_mul(2)?)?)?;
                let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
                self.spend(String::from_utf16_lossy(&units))?
            }
            0xA => {
                let (n, start) = self.length(at, low)?;
                if n > OBJECTS {
                    return None;
                }
                Plist::Array((0..n).map(|i| self.reference(start, i, depth)).collect::<Option<_>>()?)
            }
            0xD => {
                let (n, start) = self.length(at, low)?;
                if n > OBJECTS {
                    return None;
                }
                let values = start.checked_add(n.checked_mul(self.ref_size)?)?;
                let mut entries = Vec::with_capacity(n);
                for i in 0..n {
                    // A key that is no string has no name to be asked by.
                    if let Plist::String(key) = self.reference(start, i, depth)? {
                        entries.push((key, self.reference(values, i, depth)?));
                    }
                }
                Plist::Dict(entries)
            }
            _ => Plist::Other,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A list made by hand, as `plutil -convert binary1` lays one out:
    /// `{"lat": 51.5, "n": 7, "tags": ["sea", "été"]}`.
    fn sample() -> Vec<u8> {
        let mut b = b"bplist00".to_vec();
        let mut offsets = Vec::new();
        let mut object = |b: &mut Vec<u8>, bytes: &[u8]| {
            offsets.push(b.len() as u8);
            b.extend_from_slice(bytes);
        };
        // 0: the dictionary, keys 1 2 3, values 4 5 6.
        object(&mut b, &[0xD3, 1, 2, 3, 4, 5, 6]);
        object(&mut b, b"\x53lat");
        object(&mut b, b"\x51n");
        object(&mut b, b"\x54tags");
        let mut real = vec![0x23];
        real.extend_from_slice(&51.5f64.to_be_bytes());
        object(&mut b, &real);
        object(&mut b, &[0x10, 7]);
        object(&mut b, &[0xA2, 7, 8]);
        object(&mut b, b"\x53sea");
        let mut wide = vec![0x63];
        for unit in "été".encode_utf16() {
            wide.extend_from_slice(&unit.to_be_bytes());
        }
        object(&mut b, &wide);
        let table = b.len();
        b.extend_from_slice(&offsets);
        b.extend_from_slice(&[0; 6]);
        b.extend_from_slice(&[1, 1]);
        b.extend_from_slice(&(offsets.len() as u64).to_be_bytes());
        b.extend_from_slice(&0u64.to_be_bytes());
        b.extend_from_slice(&(table as u64).to_be_bytes());
        b
    }

    #[test]
    fn a_dictionary_of_numbers_strings_and_a_list_is_read() {
        let list = parse(&sample()).unwrap();
        assert_eq!(list.get("lat").and_then(Plist::number), Some(51.5));
        assert_eq!(list.get("n"), Some(&Plist::Int(7)));
        assert_eq!(
            list.get("tags"),
            Some(&Plist::Array(vec![
                Plist::String("sea".into()),
                Plist::String("été".into())
            ]))
        );
        assert_eq!(list.get("absent"), None);
    }

    fn decoded(base64_text: &str) -> Vec<u8> {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.decode(base64_text).unwrap()
    }

    /// Lists another program wrote (Python's plistlib): a place as iCloud
    /// sends one, keywords, and one with what the two lack: offsets two
    /// bytes wide, a long string and a long array (their lengths written as
    /// integers), whole numbers of every width, a dictionary inside.
    #[test]
    fn lists_another_program_wrote_are_read() {
        let place = parse(&decoded(
            "YnBsaXN0MDDYAQIDBAUGBwgJCgsMDQ4PEFZjb3Vyc2VVc3BlZWRTYWx0U2xvbld2ZXJ0QWNjU2xhdFl0aW1lc3RhbXBXaG9yekFj\
         YyO/8AAAAAAAACMAAAAAAAAAACNAUdAAAAAAACPAIkdSVGCqZSNAEAAAAAAAACNAQ1x0U47zTSNBx9eEAAAAACNAFAAAAAAAAAgZ\
         ICYqLjY6RExVXmdweYKLAAAAAAAAAQEAAAAAAAAAEQAAAAAAAAAAAAAAAAAAAJQ=",
        ))
        .unwrap();
        assert_eq!(place.get("lat").and_then(Plist::number), Some(38.7223));
        assert_eq!(place.get("lon").and_then(Plist::number), Some(-9.1393));
        assert_eq!(place.get("alt").and_then(Plist::number), Some(71.25));

        let keywords = parse(&decoded(
            "YnBsaXN0MDCjAQIDVWJlYWNoYwDpAHQA6V8QLWEgbXVjaCBsb25nZXIga2V5d29yZCB0aGFuIGZpZnRlZW4gY2hhcmFjdGVycwgM\
         EhkAAAAAAAABAQAAAAAAAAAEAAAAAAAAAAAAAAAAAAAASQ==",
        ))
        .unwrap();
        assert_eq!(
            keywords,
            Plist::Array(vec![
                Plist::String("beach".into()),
                Plist::String("été".into()),
                Plist::String("a much longer keyword than fifteen characters".into()),
            ])
        );

        let mixed = parse(&decoded(
            "YnBsaXN0MDDWAQIDBAUGBwgLHyAhUWJRZFRsaXN0UW5TbmVnUXMJ0QkKU2xhdBABrxAUDAoNDg8QERITFBUWFxgZGhscHR4QABAC\
         EAMQBBAFEAYQBxAIEAkQChALEAwQDRAOEA8QEBAREBIQExIAARFwE//////////7XxEBLHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4\
         eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4\
         eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4\
         eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4\
         eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eAAIABUAFwAZAB4AIAAkACYAJwAqAC4A\
         MABHAEkASwBNAE8AUQBTAFUAVwBZAFsAXQBfAGEAYwBlAGcAaQBrAG0AcgB7AAAAAAAAAgEAAAAAAAAAIgAAAAAAAAAAAAAAAAAA\
         Aas=",
        ))
        .unwrap();
        assert_eq!(mixed.get("n"), Some(&Plist::Int(70_000)));
        assert_eq!(mixed.get("neg"), Some(&Plist::Int(-5)));
        assert_eq!(mixed.get("b"), Some(&Plist::Bool(true)));
        assert_eq!(mixed.get("s"), Some(&Plist::String("x".repeat(300))));
        assert_eq!(
            mixed.get("list"),
            Some(&Plist::Array((0..20).map(Plist::Int).collect()))
        );
        assert_eq!(mixed.get("d").and_then(|d| d.get("lat")), Some(&Plist::Int(1)));
    }

    /// `[s, s, …]`: one ASCII string of `len` bytes, named `times` times.
    fn one_string_named(len: usize, times: usize) -> Vec<u8> {
        let mut b = b"bplist00".to_vec();
        // Offsets and references take two bytes, to reach past 255.
        let mut array = vec![0xAF, 0x11];
        array.extend_from_slice(&(times as u16).to_be_bytes());
        for _ in 0..times {
            array.extend_from_slice(&1u16.to_be_bytes());
        }
        let mut string = vec![0x5F, 0x12];
        string.extend_from_slice(&(len as u32).to_be_bytes());
        string.extend(std::iter::repeat_n(b'k', len));
        let offsets = [8u16, 8 + array.len() as u16];
        b.extend_from_slice(&array);
        b.extend_from_slice(&string);
        let table = b.len();
        for o in offsets {
            b.extend_from_slice(&o.to_be_bytes());
        }
        b.extend_from_slice(&[0; 6]);
        b.extend_from_slice(&[2, 2]);
        b.extend_from_slice(&2u64.to_be_bytes());
        b.extend_from_slice(&0u64.to_be_bytes());
        b.extend_from_slice(&(table as u64).to_be_bytes());
        b
    }

    #[test]
    fn what_a_list_takes_and_makes_is_bounded() {
        // Strings of 64 KiB in all are read, named however often.
        let ok = parse(&one_string_named(1024, 64)).unwrap();
        assert!(matches!(&ok, Plist::Array(words) if words.len() == 64));
        // One more and the list is refused, though it is 1 KiB and some.
        let list = one_string_named(1024, 65);
        assert!(list.len() < 2048);
        assert_eq!(parse(&list), None);
        // A list itself over 64 KiB is not read.
        assert_eq!(parse(&one_string_named(INPUT_MAX, 1)), None);
    }

    #[test]
    fn what_is_no_list_or_is_cut_short_is_none_and_never_a_panic() {
        assert_eq!(parse(b""), None);
        assert_eq!(parse(b"<?xml version=\"1.0\"?><plist/>"), None);
        let whole = sample();
        for end in 0..whole.len() {
            let _ = parse(&whole[..end]);
        }
        // Every byte changed in turn: an answer or none.
        for i in 0..whole.len() {
            let mut bad = whole.clone();
            bad[i] ^= 0xff;
            let _ = parse(&bad);
        }
        // A list that holds itself ends at the depth limit.
        let mut looped = whole.clone();
        let table = looped.len() - 32 - 9;
        looped[table + 6] = looped[table];
        assert_eq!(parse(&looped), None);
    }
}
