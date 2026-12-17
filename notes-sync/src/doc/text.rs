//! Compression and the versioned-document wrapper. Originally derived from
//! icloud-md.

use std::io::Read;

use super::proto::{Message, topotext, versioned_document};
use super::{DocError, Result};

/// `VersionedDocument`: the decoded wrapper; one of its versions carries the
/// payload ([`VersionedDocument::data`]).
#[derive(Debug, Clone, PartialEq)]
pub struct VersionedDocument {
    pub wrapper: versioned_document::Document,
}

impl VersionedDocument {
    /// The payload (present: `parse_versioned_document` requires it).
    pub fn data(&self) -> &[u8] {
        payload_index(&self.wrapper)
            .and_then(|index| self.wrapper.version[index].data.as_deref())
            .unwrap_or(&[])
    }
}

/// Which version carries the payload: the only one, or the only one with any
/// data. iCloud.com puts an empty version before a table's when it edits one.
pub(super) fn payload_index(wrapper: &versioned_document::Document) -> Option<usize> {
    if wrapper.version.len() == 1 {
        return Some(0);
    }
    let has_data = |version: &versioned_document::Version| version.data.as_ref().is_some_and(|data| !data.is_empty());
    let mut carrying = (0..wrapper.version.len()).filter(|&index| has_data(&wrapper.version[index]));
    carrying.next().filter(|_| carrying.next().is_none())
}

/// The most a note's document may inflate to: far above any real note's
/// text, far below what a small hostile payload can claim (1 MiB of deflate
/// inflates to 1 GiB).
pub const MAX_INFLATED_DOCUMENT: u64 = 64 << 20;

/// `decompressNoteDocument`: gunzip when the gzip magic is present, else
/// zlib-inflate. Past `MAX_INFLATED_DOCUMENT` it is `Err`, so the note is
/// undecodable rather than the sync out of memory.
pub fn decompress_note_document(buf: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    if buf.len() >= 2 && buf[0] == 0x1f && buf[1] == 0x8b {
        flate2::read::MultiGzDecoder::new(buf)
            .take(MAX_INFLATED_DOCUMENT + 1)
            .read_to_end(&mut out)?;
    } else {
        flate2::read::ZlibDecoder::new(buf)
            .take(MAX_INFLATED_DOCUMENT + 1)
            .read_to_end(&mut out)?;
    }
    if out.len() as u64 > MAX_INFLATED_DOCUMENT {
        return Err(DocError::Invalid(format!(
            "the note's document inflates past {} MiB",
            MAX_INFLATED_DOCUMENT >> 20
        )));
    }
    Ok(out)
}

/// `compressNoteDocument`: a zlib stream (not gzip) at the default level,
/// like `zlib.deflateSync(raw)`. Not byte-identical to Node's output: Apple
/// accepts any valid zlib stream, and the decoder above takes either.
pub fn compress_note_document(raw: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut enc =
        flate2::write::ZlibEncoder::new(Vec::with_capacity(raw.len() / 2 + 64), flate2::Compression::default());
    enc.write_all(raw).expect("writing to a Vec cannot fail");
    enc.finish().expect("writing to a Vec cannot fail")
}

/// `decodeNoteString`: decompress + unwrap + parse the topotext `String`.
pub fn decode_note_string(compressed: &[u8]) -> Result<topotext::String> {
    let raw = decompress_note_document(compressed)?;
    let versioned = parse_versioned_document(&raw)?;
    Ok(topotext::String::decode(versioned.data())?)
}

/// `decodeNoteBodyText`.
pub fn decode_note_body_text(compressed: &[u8]) -> Result<String> {
    Ok(decode_note_string(compressed)?.string.unwrap_or_default())
}

/// `parseVersionedDocument`: exactly one version carrying data, or `Err`
/// ([`payload_index`]).
pub fn parse_versioned_document(raw: &[u8]) -> Result<VersionedDocument> {
    let wrapper = versioned_document::Document::decode(raw)?;
    let Some(index) = payload_index(&wrapper) else {
        return Err(DocError::Invalid(format!(
            "Versioned document has {} versions - only exactly one is understood",
            wrapper.version.len()
        )));
    };
    if wrapper.version[index].data.is_none() {
        return Err(DocError::Invalid(
            "Versioned document's version carries no data payload".into(),
        ));
    }
    Ok(VersionedDocument { wrapper })
}

/// `encodeVersionedDocument`: the wrapper with its payload replaced.
pub fn encode_versioned_document(doc: &VersionedDocument, data: &[u8]) -> Result<Vec<u8>> {
    let mut wrapper = doc.wrapper.clone();
    let Some(index) = payload_index(&wrapper) else {
        return Err(DocError::Invalid(
            "Versioned document lost its version entry - refusing to encode".into(),
        ));
    };
    wrapper.version[index].data = Some(data.to_vec());
    Ok(wrapper.encode()?)
}
