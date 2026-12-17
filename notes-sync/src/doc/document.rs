//! The note CRDT document. Originally derived from icloud-md.
//!
//! Offsets, lengths and clocks count UTF-16 code units, as in icloud-md and
//! on the wire; `text` is held as a `String` and converted where needed.

use std::collections::{BTreeMap, BTreeSet};

use super::embeds::ORC;
use super::proto::topotext::vector_timestamp::{Clock, clock::ReplicaClock};
use super::proto::topotext::{self, AttachmentInfo, AttributeRun, CharID, Substring};
use super::proto::{Message, versioned_document};
use super::text::{parse_versioned_document, payload_index};
use super::{DocError, Result};
use crate::diff3::diff_indices;
use crate::js::{from_utf16, len16, utf16};

const SENTINEL_CLOCK: u32 = 0xffff_ffff;

/// How far past a run's style clock a deletion stamps it, as Apple's does.
pub(crate) const TOMBSTONE_STYLE_CLOCK_BIAS: u32 = 8;

/// `RunCoord`: a topotext `CharID`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RunCoord {
    pub replica: u32,
    pub clock: u32,
}

/// `TextRun`: one topotext `Substring`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextRun {
    pub coord: RunCoord,
    /// UTF-16 length.
    pub length: u32,
    pub anchor: RunCoord,
    pub tombstone: bool,
    /// Outgoing child edges: 0-based indexes into the runs array, always
    /// later indexes (topological order). Empty on the end sentinel.
    pub sequence: Vec<u32>,
}

/// `ReplicaEntry`: one `VectorTimestamp.Clock`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplicaEntry {
    /// 16-byte replica UUID.
    pub id: Vec<u8>,
    /// First entry is the replica's text clock, the second its style
    /// (formatting-op) clock; later entries preserved verbatim.
    pub counters: Vec<u32>,
}

/// `NoteDocument`. `attribute_runs` are the protobuf messages themselves,
/// opaque to editing logic (only `.length` is touched) and carrying unknown
/// fields through.
#[derive(Debug, Clone, PartialEq)]
pub struct NoteDocument {
    /// `versioned_document.Document.serializationVersion`.
    pub root_serialization_version: u32,
    /// `versioned_document.Version.serializationVersion`.
    pub version_serialization_version: u32,
    /// `versioned_document.Version.minimumSupportedVersion`.
    pub minimum_supported_version: u32,
    pub text: String,
    pub runs: Vec<TextRun>,
    pub replicas: Vec<ReplicaEntry>,
    pub attribute_runs: Vec<AttributeRun>,
}

/// `ApplyTextEditOptions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplyTextEditOptions {
    /// 16-byte replica UUID identifying this tool's edits.
    pub replica_id: [u8; 16],
}

/// `Splice`: one hunk of `computeSplices` (UTF-16 offsets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Splice {
    pub start: usize,
    pub delete_length: usize,
    pub insert_text: String,
}

fn invalid(message: impl Into<String>) -> DocError {
    DocError::Invalid(message.into())
}

/// `parseNoteDocument`: raw (decompressed) versioned-document bytes → model.
pub fn parse_note_document(raw: &[u8]) -> Result<NoteDocument> {
    let versioned = parse_versioned_document(raw)?;
    let version = &versioned.wrapper.version[payload_index(&versioned.wrapper).unwrap_or(0)];
    let s = topotext::String::decode(versioned.data())?;
    let Some(timestamp) = s.timestamp else {
        return Err(invalid(
            "Note document is missing its replica clock table (String field 4)",
        ));
    };
    let runs = s.substring.iter().map(parse_text_run).collect::<Result<Vec<_>>>()?;
    let replicas = timestamp
        .clock
        .iter()
        .map(parse_replica_entry)
        .collect::<Result<Vec<_>>>()?;
    Ok(NoteDocument {
        root_serialization_version: versioned.wrapper.serialization_version.unwrap_or(0),
        version_serialization_version: version.serialization_version.unwrap_or(0),
        minimum_supported_version: version.minimum_supported_version.unwrap_or(0),
        text: s.string.unwrap_or_default(),
        runs,
        replicas,
        attribute_runs: s.attribute_run,
    })
}

/// `encodeNoteDocument`: model → raw bytes (not compressed). Fails where
/// protobuf-es's `toBinary` throws (an attribute run missing a `required`
/// field, say).
pub fn encode_note_document(doc: &NoteDocument) -> Result<Vec<u8>> {
    let s = topotext::String {
        string: Some(doc.text.clone()),
        substring: doc.runs.iter().map(encode_text_run).collect(),
        timestamp: Some(topotext::VectorTimestamp {
            clock: doc.replicas.iter().map(encode_replica_entry).collect(),
            ..Default::default()
        }),
        attribute_run: doc.attribute_runs.clone(),
        ..Default::default()
    };
    let wrapper = versioned_document::Document {
        serialization_version: Some(doc.root_serialization_version),
        version: vec![versioned_document::Version {
            serialization_version: Some(doc.version_serialization_version),
            minimum_supported_version: Some(doc.minimum_supported_version),
            data: Some(s.encode()?),
            ..Default::default()
        }],
        ..Default::default()
    };
    Ok(wrapper.encode()?)
}

/// `noteDocumentRoundTrips`: `encode(parse(raw)) == raw`, byte for byte.
pub fn note_document_round_trips(raw: &[u8]) -> bool {
    match parse_note_document(raw).and_then(|doc| encode_note_document(&doc)) {
        Ok(reencoded) => reencoded == raw,
        Err(_) => false,
    }
}

/// `applyTextEdit`: per-hunk CRDT edit in place; false if the text is
/// unchanged.
pub fn apply_text_edit(doc: &mut NoteDocument, new_text: &str, options: &ApplyTextEditOptions) -> Result<bool> {
    if doc.text == new_text {
        return Ok(false);
    }
    validate_document_invariants(doc)?;

    let splices = compute_splices(&doc.text, new_text);
    apply_splices(doc, &splices, new_text, options)?;
    Ok(true)
}

/// Applies `splices` (ascending, in the old text's offsets), which turn the
/// document's text into `new_text`.
fn apply_splices(
    doc: &mut NoteDocument,
    splices: &[Splice],
    new_text: &str,
    options: &ApplyTextEditOptions,
) -> Result<()> {
    let replica_index = ensure_replica(doc, &options.replica_id)?;
    let style_clock_floor = style_clock_seed(doc, replica_index)?;
    let mut max_assigned_style_clock: i64 = -1;

    let mut structural_change = false;
    let mut inserted_new_run = false;
    let mut delta: i64 = 0;
    for splice in splices {
        let start = (splice.start as i64 + delta) as usize;
        let insert_len = len16(&splice.insert_text);
        if splice.delete_length > 0 {
            let assigned = tombstone_visible_range(doc, start, splice.delete_length, replica_index, style_clock_floor)?;
            max_assigned_style_clock = max_assigned_style_clock.max(assigned);
            structural_change = true;
        }
        if insert_len > 0 {
            let new_run = insert_visible_text(doc, start, insert_len, replica_index)?;
            inserted_new_run = inserted_new_run || new_run;
            structural_change = new_run || structural_change;
        }
        adjust_attribute_runs(
            &mut doc.attribute_runs,
            start,
            splice.delete_length,
            insert_len,
            true,
            "Attribute runs are shorter than the deleted range - document model out of sync",
        )?;
        delta += insert_len as i64 - splice.delete_length as i64;
    }

    if structural_change && let Some(replica) = doc.replicas.get_mut(replica_index as usize - 1) {
        let value = (max_assigned_style_clock + 1)
            .max(i64::from(style_clock_floor))
            .max(i64::from(inserted_new_run));
        set_counter(&mut replica.counters, 1, value as u32);
    }

    doc.text = new_text.to_string();
    validate_document_invariants(doc)
}

/// Puts a new embed in the note: a U+FFFC inserted at `offset` (UTF-16
/// units) as this replica's edit, carrying `info` as an embed made in Notes
/// does. Nothing else in the text moves, so the placeholders already there
/// keep their characters and their attachments.
pub fn insert_attachment_placeholder(
    doc: &mut NoteDocument,
    offset: usize,
    info: AttachmentInfo,
    options: &ApplyTextEditOptions,
) -> Result<()> {
    validate_document_invariants(doc)?;
    let mut units = utf16(&doc.text);
    if offset > units.len() {
        return Err(invalid("An attachment's place is past the end of the note text"));
    }
    units.insert(offset, ORC);
    let splice = Splice {
        start: offset,
        delete_length: 0,
        insert_text: from_utf16(&[ORC]),
    };
    apply_splices(doc, &[splice], &from_utf16(&units), options)?;
    mark_attachment_placeholder(doc, offset, info)
}

/// Takes an embed out of the note: the U+FFFC at `offset` (UTF-16 units),
/// which must carry the attachment `attachment_identifier`, is deleted as
/// this replica's edit, the way [`apply_text_edit`] deletes any character.
/// Nothing else in the text changes, so the other placeholders keep their
/// characters and their attachments.
pub fn delete_attachment_placeholder(
    doc: &mut NoteDocument,
    offset: usize,
    attachment_identifier: &str,
    options: &ApplyTextEditOptions,
) -> Result<()> {
    validate_document_invariants(doc)?;
    let mut units = utf16(&doc.text);
    if units.get(offset) != Some(&ORC) {
        return Err(invalid("There is no attachment placeholder where one is expected"));
    }
    let holds = attribute_run_at(&doc.attribute_runs, offset)
        .and_then(|(index, _)| doc.attribute_runs[index].attachment_info.as_ref())
        .and_then(|info| info.attachment_identifier.as_deref());
    if holds != Some(attachment_identifier) {
        return Err(invalid("The attachment placeholder holds another attachment"));
    }
    units.remove(offset);
    let splice = Splice {
        start: offset,
        delete_length: 1,
        insert_text: String::new(),
    };
    apply_splices(doc, &[splice], &from_utf16(&units), options)
}

/// Gives the U+FFFC at `offset` (UTF-16 units) its embed: the character
/// gets an attribute run of its own carrying `info`, with the paragraph
/// style of the run it was part of.
pub fn mark_attachment_placeholder(doc: &mut NoteDocument, offset: usize, info: AttachmentInfo) -> Result<()> {
    if utf16(&doc.text).get(offset) != Some(&ORC) {
        return Err(invalid("There is no attachment placeholder where one is expected"));
    }
    let Some((index, run_start)) = attribute_run_at(&doc.attribute_runs, offset) else {
        return Err(invalid(
            "Attribute runs are shorter than the note text - document model out of sync",
        ));
    };
    let run = doc.attribute_runs[index].clone();
    let length = run.len() as usize;
    if run.attachment_info.is_some() {
        return Err(invalid("The attachment placeholder already holds an attachment"));
    }
    let piece = |length: usize| AttributeRun {
        length: Some(length as u32),
        ..run.clone()
    };
    let mut pieces = Vec::with_capacity(3);
    if offset > run_start {
        pieces.push(piece(offset - run_start));
    }
    pieces.push(AttributeRun {
        length: Some(1),
        paragraph_style: run.paragraph_style.clone(),
        attachment_info: Some(info),
        ..AttributeRun::default()
    });
    if run_start + length > offset + 1 {
        pieces.push(piece(run_start + length - offset - 1));
    }
    doc.attribute_runs.splice(index..=index, pieces);
    Ok(())
}

/// The attribute run covering `offset` (UTF-16 units): its index, and where
/// it starts.
fn attribute_run_at(runs: &[AttributeRun], offset: usize) -> Option<(usize, usize)> {
    let mut run_start = 0usize;
    for (index, run) in runs.iter().enumerate() {
        let length = run.len() as usize;
        if offset < run_start + length {
            return Some((index, run_start));
        }
        run_start += length;
    }
    None
}

fn set_counter(counters: &mut Vec<u32>, index: usize, value: u32) {
    if counters.len() <= index {
        counters.resize(index + 1, 0);
    }
    counters[index] = value;
}

/// `buildInitialNoteDocument`: a fresh document holding `text`.
pub fn build_initial_note_document(text: &str, replica_id: &[u8; 16]) -> Result<NoteDocument> {
    if text.is_empty() {
        return Err(invalid(
            "A new note needs some text - refusing to create an empty document",
        ));
    }
    let mut doc = NoteDocument {
        root_serialization_version: 0,
        version_serialization_version: 0,
        minimum_supported_version: 0,
        text: String::new(),
        runs: initial_runs(),
        replicas: Vec::new(),
        attribute_runs: Vec::new(),
    };
    apply_text_edit(
        &mut doc,
        text,
        &ApplyTextEditOptions {
            replica_id: *replica_id,
        },
    )?;
    Ok(doc)
}

/// The zero-length replica-0 origin run pointing at the end sentinel.
pub(crate) fn initial_runs() -> Vec<TextRun> {
    vec![
        TextRun {
            coord: RunCoord { replica: 0, clock: 0 },
            length: 0,
            anchor: RunCoord { replica: 0, clock: 0 },
            tombstone: false,
            sequence: vec![1],
        },
        TextRun {
            coord: RunCoord {
                replica: 0,
                clock: SENTINEL_CLOCK,
            },
            length: 0,
            anchor: RunCoord {
                replica: 0,
                clock: SENTINEL_CLOCK,
            },
            tombstone: false,
            sequence: Vec::new(),
        },
    ]
}

// --- child-edge surgery -----------------------------------------------------

fn shift_child_edges(runs: &mut [TextRun], threshold: u32, delta: u32) {
    for run in runs {
        for edge in &mut run.sequence {
            if *edge >= threshold {
                *edge += delta;
            }
        }
    }
}

/// `splitRunAt`: splits `runs[index]` at `offset` into head and tail; the
/// tail lands at `index + 1`.
fn split_run_at(runs: &mut Vec<TextRun>, index: usize, offset: u32) -> Result<()> {
    let ok = runs.get(index).is_some_and(|run| offset > 0 && offset < run.length);
    if !ok {
        return Err(invalid(format!(
            "Cannot split run {index} at offset {offset} - CRDT model out of sync"
        )));
    }
    shift_child_edges(runs, index as u32 + 1, 1);
    let run = &mut runs[index];
    let tail = TextRun {
        coord: RunCoord {
            replica: run.coord.replica,
            clock: run.coord.clock.wrapping_add(offset),
        },
        length: run.length - offset,
        anchor: run.anchor,
        tombstone: run.tombstone,
        sequence: std::mem::replace(&mut run.sequence, vec![index as u32 + 1]),
    };
    run.length = offset;
    runs.insert(index + 1, tail);
    Ok(())
}

/// `insertRunAt`: splices a fresh `run` in at `index` and into the child
/// graph between its new array neighbours.
pub fn insert_run_at(runs: &mut Vec<TextRun>, index: usize, mut run: TextRun) {
    shift_child_edges(runs, index as u32, 1);
    if index > 0 && index - 1 < runs.len() {
        let predecessor = &mut runs[index - 1];
        if let Some(edge) = predecessor.sequence.iter().position(|&c| c == index as u32 + 1) {
            predecessor.sequence[edge] = index as u32;
            run.sequence = vec![index as u32 + 1];
        } else {
            run.sequence = std::mem::replace(&mut predecessor.sequence, vec![index as u32]);
        }
    } else {
        run.sequence = vec![index as u32 + 1];
    }
    runs.insert(index, run);
}

// --- parsing ---------------------------------------------------------------

/// `parseTextRun`.
pub fn parse_text_run(run: &Substring) -> Result<TextRun> {
    let (Some(coord), Some(anchor)) = (&run.char_id, &run.timestamp) else {
        return Err(invalid("Substring is missing charID, length, or timestamp"));
    };
    let mut tombstone = false;
    if let Some(value) = run.tombstone {
        if value != 1 {
            return Err(invalid(format!(
                "Substring tombstone flag has unexpected value {value}"
            )));
        }
        tombstone = true;
    }
    Ok(TextRun {
        coord: RunCoord {
            replica: coord.replica_id.unwrap_or(0),
            clock: coord.clock.unwrap_or(0),
        },
        length: run.length.unwrap_or(0),
        anchor: RunCoord {
            replica: anchor.replica_id.unwrap_or(0),
            clock: anchor.clock.unwrap_or(0),
        },
        tombstone,
        sequence: run.child.clone(),
    })
}

fn parse_replica_entry(entry: &Clock) -> Result<ReplicaEntry> {
    let id = entry.replica_uuid.clone().unwrap_or_default();
    if id.len() != 16 {
        return Err(invalid("Replica clock entry does not start with a 16-byte UUID"));
    }
    let counters = entry
        .replica_clock
        .iter()
        .map(|counter| {
            if counter.subclock.is_some() {
                return Err(invalid(
                    "Replica clock entry carries a subclock this tool doesn't understand - refusing to touch this note",
                ));
            }
            Ok(counter.clock.unwrap_or(0))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(ReplicaEntry { id, counters })
}

// --- encoding --------------------------------------------------------------

/// `encodeTextRun`.
pub fn encode_text_run(run: &TextRun) -> Substring {
    Substring {
        char_id: Some(CharID {
            replica_id: Some(run.coord.replica),
            clock: Some(run.coord.clock),
            ..Default::default()
        }),
        length: Some(run.length),
        timestamp: Some(CharID {
            replica_id: Some(run.anchor.replica),
            clock: Some(run.anchor.clock),
            ..Default::default()
        }),
        tombstone: run.tombstone.then_some(1),
        child: run.sequence.clone(),
        ..Default::default()
    }
}

fn encode_replica_entry(entry: &ReplicaEntry) -> Clock {
    Clock {
        replica_uuid: Some(entry.id.clone()),
        replica_clock: entry
            .counters
            .iter()
            .map(|&clock| ReplicaClock {
                clock: Some(clock),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

// --- editing ---------------------------------------------------------------

fn is_high_surrogate(code: u16) -> bool {
    (0xd800..=0xdbff).contains(&code)
}

fn is_low_surrogate(code: u16) -> bool {
    (0xdc00..=0xdfff).contains(&code)
}

/// `computeSplice` over UTF-16 units: `(start, deleteLength, insert units)`.
pub(crate) fn compute_splice16(old: &[u16], new: &[u16]) -> (usize, usize, Vec<u16>) {
    let max_prefix = old.len().min(new.len());
    let mut prefix = 0;
    while prefix < max_prefix && old[prefix] == new[prefix] {
        prefix += 1;
    }
    while prefix > 0 && is_high_surrogate(old[prefix - 1]) {
        prefix -= 1;
    }
    let max_suffix = old.len().min(new.len()) - prefix;
    let mut suffix = 0;
    while suffix < max_suffix && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix] {
        suffix += 1;
    }
    while suffix > 0 && is_low_surrogate(old[old.len() - suffix]) {
        suffix -= 1;
    }
    (
        prefix,
        old.len() - prefix - suffix,
        new[prefix..new.len() - suffix].to_vec(),
    )
}

/// `computeSplice`: the single spanning splice.
pub fn compute_splice(old_text: &str, new_text: &str) -> Splice {
    let (start, delete_length, insert) = compute_splice16(&utf16(old_text), &utf16(new_text));
    Splice {
        start,
        delete_length,
        insert_text: from_utf16(&insert),
    }
}

/// `computeSplices`: per-hunk splices (line-level LCS via node-diff3's
/// `diffIndices`, each hunk tightened with `computeSplice`).
///
/// Text an edit leaves alone is never deleted and typed again, which would
/// lose what Markdown doesn't show of it (a list item's dash or checklist
/// identity, a code line's styling) or refuse the push (an embed): lines
/// are matched without their trailing whitespace, the lines both texts
/// start and end with are never in a hunk, and a hunk of several changed
/// lines is tightened a line at a time. Its old and new lines are paired in
/// order; where one side has more lines, the others are added or removed
/// whole, at the hunk's end or at its start, whichever changes less (and,
/// as often both change as much, whichever leaves the paired lines closer).
/// What a changed line keeps of itself is kept ([`refine_replacement`]).
/// A hunk, or the whole edit, is instead one replacement where that changes
/// less: a line broken in two or two lines joined is the one line break.
pub fn compute_splices(old_text: &str, new_text: &str) -> Vec<Splice> {
    if old_text == new_text {
        return Vec::new();
    }
    let old_lines = split_lines_inclusive(&utf16(old_text));
    let new_lines = split_lines_inclusive(&utf16(new_text));
    let old_offsets = line_start_offsets(&old_lines);

    // Lines are matched by their text without trailing whitespace, which
    // push trims from every line but a code block's: a line that only lost
    // its trailing spaces is the same line, and isn't taken for another (an
    // empty one, say) that happens to match it as well. Such a pair is
    // tightened as a change of its own.
    let key = |line: &Vec<u16>| -> Vec<u16> {
        let (body, newline) = match line.split_last() {
            Some((&last, body)) if last == u16::from(b'\n') => (body, true),
            _ => (&line[..], false),
        };
        let kept = body.len() - body.iter().rev().take_while(|&&u| u == 32 || u == 9).count();
        let mut key = body[..kept].to_vec();
        key.extend(newline.then_some(u16::from(b'\n')));
        key
    };
    let old_keys: Vec<Vec<u16>> = old_lines.iter().map(key).collect();
    let new_keys: Vec<Vec<u16>> = new_lines.iter().map(key).collect();
    // The lines both start and end with are left out of the diff: where
    // the longest common subsequence can be had more than one way (equal
    // lines, an embed's alone on each), it is then had without them.
    let prefix = old_keys.iter().zip(&new_keys).take_while(|(a, b)| a == b).count();
    let suffix = old_keys[prefix..]
        .iter()
        .rev()
        .zip(new_keys[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let old_middle = &old_keys[prefix..old_keys.len() - suffix];
    let new_middle = &new_keys[prefix..new_keys.len() - suffix];

    let mut splices = Vec::new();
    // The matched line pairs from (old, new) up to `old_end`.
    let matched = |from: (usize, usize), old_end: usize, splices: &mut Vec<Splice>| {
        for offset in 0..old_end - from.0 {
            let (old, new) = (from.0 + offset, from.1 + offset);
            tighten(&old_lines[old], &new_lines[new], old_offsets[old], splices);
        }
    };
    let mut next = (0, 0);
    for hunk in diff_indices(old_middle, new_middle) {
        let (old_first, old_count) = (hunk.buffer1.0 + prefix, hunk.buffer1.1);
        let (new_first, new_count) = (hunk.buffer2.0 + prefix, hunk.buffer2.1);
        matched(next, old_first, &mut splices);
        next = (old_first + old_count, new_first + new_count);
        let old_group = |from: usize, count: usize| old_lines[old_first + from..old_first + from + count].concat();
        let new_group = |from: usize, count: usize| new_lines[new_first + from..new_first + from + count].concat();
        let at = |from: usize| old_offsets[old_first + from];
        if old_count == 0 || new_count == 0 {
            tighten(&old_group(0, old_count), &new_group(0, new_count), at(0), &mut splices);
            continue;
        }
        let pairs = old_count.min(new_count);
        // (old line, new line) offsets of the pairs, and where the lines
        // one side has over goes, for the hunk's end and its start.
        let align = |old_skip: usize, new_skip: usize, extra_at_end: bool| {
            let mut out = Vec::new();
            let (old_extra, new_extra) = (old_count - pairs, new_count - pairs);
            let extra = |out: &mut Vec<Splice>, from_old: usize, from_new: usize| {
                tighten(
                    &old_group(from_old, old_extra),
                    &new_group(from_new, new_extra),
                    at(from_old),
                    out,
                )
            };
            if !extra_at_end {
                extra(&mut out, 0, 0);
            }
            let mut pair_cost = 0;
            for pair in 0..pairs {
                pair_cost += tighten(
                    &old_group(old_skip + pair, 1),
                    &new_group(new_skip + pair, 1),
                    at(old_skip + pair),
                    &mut out,
                );
            }
            if extra_at_end {
                extra(&mut out, pairs, pairs);
            }
            let cost: usize = out.iter().map(|s| s.delete_length + len16(&s.insert_text)).sum();
            ((cost, pair_cost), out)
        };
        let front = align(0, 0, true);
        let mut chosen = if old_count == new_count {
            front
        } else {
            let back = align(old_count - pairs, new_count - pairs, false);
            if back.0 < front.0 { back } else { front }
        };
        // A line broken in two or two joined is one character's change, which
        // pairing lines turns into half a line typed again: the hunk as one
        // replacement, when that changes less.
        let mut whole = Vec::new();
        let whole_cost = tighten(&old_group(0, old_count), &new_group(0, new_count), at(0), &mut whole);
        if whole_cost < chosen.0.0 {
            chosen.1 = whole;
        }
        splices.extend(chosen.1);
    }
    matched(next, old_lines.len(), &mut splices);
    // Never more than the one stretch from the first change to the last:
    // where lines only differing in trailing whitespace pair up the wrong
    // way, or an edit is one stretch (a line broken in two), that is less.
    let cost = |splices: &[Splice]| -> usize { splices.iter().map(|s| s.delete_length + len16(&s.insert_text)).sum() };
    let mut whole = Vec::new();
    if tighten(&utf16(old_text), &utf16(new_text), 0, &mut whole) < cost(&splices) {
        return whole;
    }
    splices
}

/// The splices that turn `old` (at `old_start` in the old text) into `new`,
/// added to `out`: one, tightened ([`compute_splice16`]), or the pieces of a
/// replacement ([`refine_replacement`]). How many units they delete and
/// insert.
fn tighten(old: &[u16], new: &[u16], old_start: usize, out: &mut Vec<Splice>) -> usize {
    let (start, delete_length, insert) = compute_splice16(old, new);
    if delete_length == 0 && insert.is_empty() {
        return 0;
    }
    let mut cost = 0;
    for (at, delete_length, insert) in refine_replacement(&old[start..start + delete_length], &insert) {
        cost += delete_length + insert.len();
        out.push(Splice {
            start: old_start + start + at,
            delete_length,
            insert_text: from_utf16(&insert),
        });
    }
    cost
}

/// The most characters a replacement may change (deleted plus inserted) for
/// [`refine_replacement`] to diff it: the diff's work grows with the length
/// times this, and its memory with its square, never with the length alone.
pub(crate) const MAX_REFINED_EDIT: usize = 1000;

/// A replacement of `deleted` by `inserted` (UTF-16) as the splices of a
/// character diff of the two, `(offset in deleted, delete length, insert)`:
/// the characters they have in common are kept, not deleted and typed again
/// (a line's trailing space trimmed next to a line added after it is one
/// replacement, and would retype the line; two words changed far apart in a
/// long line are two splices). One splice when either is empty, or when they
/// differ in more than [`MAX_REFINED_EDIT`] characters.
fn refine_replacement(deleted: &[u16], inserted: &[u16]) -> Vec<(usize, usize, Vec<u16>)> {
    let whole = || vec![(0, deleted.len(), inserted.to_vec())];
    if deleted.is_empty() || inserted.is_empty() {
        return whole();
    }
    let old: Vec<char> = char::decode_utf16(deleted.iter().copied())
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    let new: Vec<char> = char::decode_utf16(inserted.iter().copied())
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    if old.iter().chain(&new).any(|&c| c == char::REPLACEMENT_CHARACTER) {
        return whole();
    }
    let Some(hunks) = myers_hunks(&old, &new, MAX_REFINED_EDIT) else {
        return whole();
    };
    let offsets = |chars: &[char]| -> Vec<usize> {
        let mut offsets = vec![0];
        for c in chars {
            offsets.push(offsets[offsets.len() - 1] + c.len_utf16());
        }
        offsets
    };
    let (old_offsets, new_offsets) = (offsets(&old), offsets(&new));
    hunks
        .into_iter()
        .map(|(old_at, old_end, new_at, new_end)| {
            let start = old_offsets[old_at];
            (
                start,
                old_offsets[old_end] - start,
                inserted[new_offsets[new_at]..new_offsets[new_end]].to_vec(),
            )
        })
        .collect()
}

/// A shortest edit from `a` to `b` (Myers' greedy diff) as its hunks,
/// `(a start, a end, b start, b end)` in order, or `None` when it changes
/// more than `max_edit` items. Work is the length of the two times the
/// edit's size, memory the size squared.
pub(crate) fn myers_hunks<T: PartialEq>(
    a: &[T],
    b: &[T],
    max_edit: usize,
) -> Option<Vec<(usize, usize, usize, usize)>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max_d = (max_edit as isize).min(n + m);
    let offset = max_d + 1;
    // v[k + offset]: the furthest x reached on diagonal k; `trace[d]` the
    // diagonals -d..=d as they stood before step d.
    let mut v = vec![0isize; 2 * offset as usize + 1];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    for d in 0..=max_d {
        trace.push(v[(offset - d) as usize..=(offset + d) as usize].to_vec());
        for k in (-d..=d).step_by(2) {
            let at = |k: isize| v[(k + offset) as usize];
            let mut x = if k == -d || (k != d && at(k - 1) < at(k + 1)) {
                at(k + 1)
            } else {
                at(k - 1) + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[(k + offset) as usize] = x;
            if x >= n && y >= m {
                return Some(backtrack(&trace, n, m));
            }
        }
    }
    None
}

/// The hunks of the edit `myers_hunks` found, walked back from the end.
fn backtrack(trace: &[Vec<isize>], n: isize, m: isize) -> Vec<(usize, usize, usize, usize)> {
    // Each step one item deleted (x) or inserted (y), from its start point.
    let mut steps: Vec<(isize, isize, bool)> = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (1..trace.len() as isize).rev() {
        let row = &trace[d as usize];
        let at = |k: isize| row[(k + d) as usize];
        let k = x - y;
        let down = k == -d || (k != d && at(k - 1) < at(k + 1));
        let previous_k = if down { k + 1 } else { k - 1 };
        let previous_x = at(previous_k);
        let previous_y = previous_x - previous_k;
        steps.push((previous_x, previous_y, down));
        x = previous_x;
        y = previous_y;
    }
    steps.reverse();
    let mut hunks: Vec<(usize, usize, usize, usize)> = Vec::new();
    for (x, y, inserted) in steps {
        let (x, y) = (x as usize, y as usize);
        let (x_end, y_end) = if inserted { (x, y + 1) } else { (x + 1, y) };
        match hunks.last_mut() {
            Some(last) if last.1 == x && last.3 == y => {
                last.1 = x_end;
                last.3 = y_end;
            }
            _ => hunks.push((x, x_end, y, y_end)),
        }
    }
    hunks
}

fn split_lines_inclusive(text: &[u16]) -> Vec<Vec<u16>> {
    let mut lines: Vec<Vec<u16>> = text
        .split(|&u| u == u16::from(b'\n'))
        .map(|line| {
            let mut l = line.to_vec();
            l.push(u16::from(b'\n'));
            l
        })
        .collect();
    let last = lines.len() - 1;
    if lines[last] == [u16::from(b'\n')] {
        lines.pop();
    } else {
        lines[last].pop();
    }
    lines
}

fn line_start_offsets(lines: &[Vec<u16>]) -> Vec<usize> {
    let mut offsets = vec![0];
    for line in lines {
        offsets.push(offsets[offsets.len() - 1] + line.len());
    }
    offsets
}

/// `isSentinel`.
pub fn run_is_sentinel(run: &TextRun) -> bool {
    run.coord.clock == SENTINEL_CLOCK
}

pub(crate) fn visible_length(runs: &[TextRun]) -> u64 {
    runs.iter().filter(|r| !r.tombstone).map(|r| u64::from(r.length)).sum()
}

/// Walks the visible range [start, end), splitting at the boundaries, and
/// calls `restamp(target)` on each covered visible run (`tombstoneVisibleRange`
/// / `restampVisibleRange` share this loop).
pub(crate) fn for_each_visible_piece(
    runs: &mut Vec<TextRun>,
    start: usize,
    end: usize,
    mut restamp: impl FnMut(&mut TextRun) -> Result<()>,
) -> Result<()> {
    let mut visible = 0usize;
    let mut i = 0usize;
    while i < runs.len() && visible < end {
        let run = &runs[i];
        if run.tombstone || run.length == 0 || run_is_sentinel(run) {
            i += 1;
            continue;
        }
        let run_start = visible;
        let run_end = run_start + run.length as usize;
        if run_end <= start {
            visible = run_end;
            i += 1;
            continue;
        }
        let mut target_index = i;
        let mut target_start = run_start;
        if start > run_start {
            split_run_at(runs, i, (start - run_start) as u32)?;
            target_index = i + 1;
            target_start = start;
        }
        if end < target_start + runs[target_index].length as usize {
            split_run_at(runs, target_index, (end - target_start) as u32)?;
        }
        restamp(&mut runs[target_index])?;
        visible = target_start + runs[target_index].length as usize;
        i = target_index + 1;
    }
    Ok(())
}

fn tombstone_visible_range(
    doc: &mut NoteDocument,
    start: usize,
    length: usize,
    replica_index: u32,
    style_clock_floor: u32,
) -> Result<i64> {
    let end = start + length;
    if end as u64 > visible_length(&doc.runs) {
        return Err(invalid(
            "Tombstone range extends past the end of the visible text - CRDT model out of sync",
        ));
    }
    let mut max_assigned: i64 = -1;
    for_each_visible_piece(&mut doc.runs, start, end, |target| {
        let assigned =
            (i64::from(target.anchor.clock) + i64::from(TOMBSTONE_STYLE_CLOCK_BIAS)).max(i64::from(style_clock_floor));
        target.tombstone = true;
        target.anchor = RunCoord {
            replica: replica_index,
            clock: assigned as u32,
        };
        max_assigned = max_assigned.max(assigned);
        Ok(())
    })?;
    Ok(max_assigned)
}

/// `applyFormattingOp`: restamps every visible substring overlapping the
/// ranges with (us, max(old + 1, floor)) and advances the style clock.
pub fn apply_formatting_op(doc: &mut NoteDocument, ranges: &[(usize, usize)], replica_id: &[u8; 16]) -> Result<()> {
    let replica_index = ensure_replica(doc, replica_id)?;
    let style_clock_floor = style_clock_seed(doc, replica_index)?;
    let mut max_assigned: i64 = -1;
    for &(start, end) in ranges {
        for_each_visible_piece(&mut doc.runs, start, end, |target| {
            let assigned = (i64::from(target.anchor.clock) + 1).max(i64::from(style_clock_floor));
            target.anchor = RunCoord {
                replica: replica_index,
                clock: assigned as u32,
            };
            max_assigned = max_assigned.max(assigned);
            Ok(())
        })?;
    }
    let value = (max_assigned + 1).max(i64::from(style_clock_floor));
    set_counter(&mut doc.replicas[replica_index as usize - 1].counters, 1, value as u32);
    Ok(())
}

/// Where visible position `start` falls in `runs` (splitting a run it lands
/// inside): the insertion index, as `insertVisibleText` computes it.
pub(crate) fn find_insert_index(runs: &mut Vec<TextRun>, start: usize) -> Result<usize> {
    let mut visible = 0usize;
    let mut insert_index = runs.len();
    let mut i = 0;
    while i < runs.len() {
        let run = &runs[i];
        if run_is_sentinel(run) {
            insert_index = i;
            break;
        }
        if run.tombstone || run.length == 0 {
            insert_index = i + 1;
            i += 1;
            continue;
        }
        let run_end = visible + run.length as usize;
        if start < run_end {
            let offset = start - visible;
            if offset == 0 {
                insert_index = i;
            } else {
                split_run_at(runs, i, offset as u32)?;
                insert_index = i + 1;
            }
            break;
        }
        visible = run_end;
        insert_index = i + 1;
        i += 1;
    }
    Ok(insert_index)
}

fn insert_visible_text(doc: &mut NoteDocument, start: usize, length: usize, replica_index: u32) -> Result<bool> {
    let clock = doc
        .replicas
        .get(replica_index as usize - 1)
        .and_then(|r| r.counters.first().copied())
        .ok_or_else(|| invalid("Replica entry has no text clock counter"))?;
    if start as u64 > visible_length(&doc.runs) {
        return Err(invalid(
            "Insertion point is past the end of the visible text - CRDT model out of sync",
        ));
    }
    let insert_index = find_insert_index(&mut doc.runs, start)?;
    let length = length as u32;

    if insert_index > 0 {
        let previous = &mut doc.runs[insert_index - 1];
        if !previous.tombstone
            && !run_is_sentinel(previous)
            && previous.coord.replica == replica_index
            && u64::from(previous.coord.clock) + u64::from(previous.length) == u64::from(clock)
        {
            previous.length += length;
            doc.replicas[replica_index as usize - 1].counters[0] = clock.wrapping_add(length);
            return Ok(false);
        }
    }

    insert_run_at(
        &mut doc.runs,
        insert_index,
        TextRun {
            coord: RunCoord {
                replica: replica_index,
                clock,
            },
            length,
            anchor: RunCoord {
                replica: replica_index,
                clock: 0,
            },
            tombstone: false,
            sequence: Vec::new(),
        },
    );
    doc.replicas[replica_index as usize - 1].counters[0] = clock.wrapping_add(length);
    Ok(true)
}

/// `ensureReplica`: the 1-based replica-table index for `replica_id`, adding
/// an entry (both clocks at the table's maxima) on first contact. The table
/// is left in UUID order, as Apple's apps take it to be; a document that
/// came out of order is written anew ([`repair_replica_order`]).
fn ensure_replica(doc: &mut NoteDocument, replica_id: &[u8; 16]) -> Result<u32> {
    let readings = (!replicas_in_order(doc)).then(|| all_readings(doc)).transpose()?;
    if !doc.replicas.iter().any(|r| r.id == replica_id) {
        let highest = |counter: usize| {
            let clocks = doc.replicas.iter().filter_map(|r| r.counters.get(counter).copied());
            clocks.max().unwrap_or(0)
        };
        let counters = vec![highest(0), highest(1)];
        doc.replicas.push(ReplicaEntry {
            id: replica_id.to_vec(),
            counters,
        });
    }
    sort_replicas(doc);
    let index = replica_number(doc, replica_id);
    if let Some(readings) = readings {
        write_anew(doc, &readings, index)?;
    }
    Ok(index)
}

/// Whether the replica table is in UUID order, as Apple's apps take it to be.
pub fn replicas_in_order(doc: &NoteDocument) -> bool {
    in_order(&doc.replicas)
}

fn in_order(table: &[ReplicaEntry]) -> bool {
    table.is_sorted_by(|a, b| a.id <= b.id)
}

/// The 1-based place of a replica in the table; 0 when it is not there.
fn replica_number(doc: &NoteDocument, id: &[u8]) -> u32 {
    let index = doc.replicas.iter().position(|r| r.id == id);
    index.map_or(0, |i| i as u32 + 1)
}

/// Puts the replica table in UUID order, every run still naming the replica
/// it named.
fn sort_replicas(doc: &mut NoteDocument) {
    let mut order: Vec<usize> = (0..doc.replicas.len()).collect();
    order.sort_by(|&a, &b| doc.replicas[a].id.cmp(&doc.replicas[b].id));
    let mut new_number = vec![0u32; order.len() + 1];
    for (new, &old) in order.iter().enumerate() {
        new_number[old + 1] = new as u32 + 1;
    }
    for run in &mut doc.runs {
        for id in [&mut run.coord, &mut run.anchor] {
            // A number outside the table stays as it is: the document is refused for it.
            id.replica = new_number.get(id.replica as usize).copied().unwrap_or(id.replica);
        }
    }
    doc.replicas = order.iter().map(|&old| doc.replicas[old].clone()).collect();
}

/// Makes a document whose replica table is out of order one every device can
/// merge, its text and formatting unchanged.
///
/// Apple's apps take a run's replica number as a place in the sorted table,
/// whatever order the table was written in, so out of order they credit
/// characters to the wrong replica (DESIGN.md, "Replica order"). Sorting the
/// table is not enough: a device that has taken the document in that way
/// holds the same text under other names, and would show it twice. So every
/// character is deleted under its every name, and the text written anew.
/// Versions up to 0.21 left such documents.
pub fn repair_replica_order(doc: &mut NoteDocument, replica_id: &[u8; 16]) -> Result<()> {
    validate_document_invariants(doc)?;
    ensure_replica(doc, replica_id)?;
    validate_document_invariants(doc)
}

/// One run's span as a particular reading of the replica table assigns it:
/// which reading (`0` is the table as written; `1..` are sorted unsorted
/// prefixes), the run's topological index in `doc.runs`, and `[start, end)`.
#[derive(Clone, Copy)]
struct ReadSpan {
    reading: usize,
    run_index: usize,
    start: u32,
    end: u32,
}

fn spans_under(doc: &NoteDocument, table: &[ReplicaEntry], reading: usize) -> Result<Vec<(Vec<u8>, ReadSpan)>> {
    let mut out = Vec::new();
    for (run_index, run) in doc.runs.iter().enumerate() {
        if run_is_sentinel(run) || run.length == 0 {
            continue;
        }
        let Some(replica) = run.coord.replica.checked_sub(1).and_then(|idx| table.get(idx as usize)) else {
            continue;
        };
        let end = run
            .coord
            .clock
            .checked_add(run.length)
            .ok_or_else(|| invalid("A run's clock is out of range"))?;
        out.push((
            replica.id.clone(),
            ReadSpan {
                reading,
                run_index,
                start: run.coord.clock,
                end,
            },
        ));
    }
    Ok(out)
}

/// Every span the document holds under every reading a device may have taken
/// of it: the table as written (`reading = 0`), plus every unsorted prefix
/// sorted by UUID (a tool that appends its entry last leaves earlier devices
/// with a prefix of the table).
fn all_readings(doc: &NoteDocument) -> Result<Vec<(Vec<u8>, ReadSpan)>> {
    let mut out = spans_under(doc, &doc.replicas, 0)?;
    let mut reading = 1usize;
    for entries in 2..=doc.replicas.len() {
        let prefix = &doc.replicas[..entries];
        if in_order(prefix) {
            continue;
        }
        let mut sorted = prefix.to_vec();
        sorted.sort_by(|a, b| a.id.cmp(&b.id));
        out.extend(spans_under(doc, &sorted, reading)?);
        reading += 1;
    }
    Ok(out)
}

/// Whether two clock-adjacent tombstone pieces `p1` (`[a, b)`) and `p2`
/// (`[b, c)`) of the same replica can be chained `p1 -> p2`.
///
/// Apple's `TTMergeableString` matches incoming substrings by start `TopoID`:
/// if an unsplit run `(R, a..c)` on a device is tombstoned by separate pieces
/// `p1` and `p2`, `p1` must be visited before `p2` so `p1` splits `(R, a..c)`
/// at `b` before `p2` arrives. Hanging all pieces directly off the origin lets
/// RGA's descending-clock sibling order visit `p2` first and fail with
/// `TopoText Code=-2` ("two characters with the same id"). Chaining `p1 -> p2`
/// whenever `p1` precedes `p2` in at least one reading and `p2` never precedes
/// `p1` in any reading preserves splitting order without ever creating a cycle
/// against reversed same-replica edits.
fn should_chain(spans: &[ReadSpan], p1: (u32, u32), p2: (u32, u32)) -> bool {
    if p1.1 != p2.0 {
        return false;
    }
    let mut forward = false;
    let mut backward = false;
    for s1 in spans.iter().filter(|s| s.start <= p1.0 && p1.1 <= s.end) {
        for s2 in spans
            .iter()
            .filter(|s| s.reading == s1.reading && s.start <= p2.0 && p2.1 <= s.end)
        {
            if s1.run_index <= s2.run_index {
                forward = true;
            } else {
                backward = true;
            }
        }
    }
    forward && !backward
}

/// Deletes every character of the document under every reading in `readings`,
/// and writes the whole text again as replica `ours` (1-based). Clock-adjacent
/// tombstone pieces of the same replica are chained when every reading that
/// contains both agrees on their order; distinct replicas and disagreeing
/// pieces remain unordered so no device can hit a graph cycle on merge.
fn write_anew(doc: &mut NoteDocument, readings: &[(Vec<u8>, ReadSpan)], ours: u32) -> Result<()> {
    let style_clock = {
        let run_max = doc
            .runs
            .iter()
            .filter(|run| !run_is_sentinel(run))
            .map(|run| run.anchor.clock)
            .max()
            .unwrap_or(0);
        let table_max = doc
            .replicas
            .iter()
            .filter_map(|r| r.counters.get(1).copied())
            .max()
            .unwrap_or(0);
        run_max
            .max(table_max)
            .saturating_add(TOMBSTONE_STYLE_CLOCK_BIAS)
            .max(style_clock_seed(doc, ours)?)
    };
    let mut by_replica: BTreeMap<u32, Vec<ReadSpan>> = BTreeMap::new();
    for (id, span) in readings {
        by_replica.entry(replica_number(doc, id)).or_default().push(*span);
    }
    let mut runs = Vec::new();
    let mut chain_heads: Vec<u32> = Vec::new();
    let mut chained_to_next: Vec<bool> = Vec::new();
    for (&replica, spans) in &by_replica {
        let counters = &mut doc.replicas[replica as usize - 1].counters;
        let end = spans.iter().map(|s| s.end).max().unwrap_or(0);
        set_counter(counters, 0, end.max(counters.first().copied().unwrap_or(0)));
        // Cut wherever a run begins or ends in any reading.
        let cuts: BTreeSet<u32> = spans.iter().flat_map(|s| [s.start, s.end]).collect();
        let cuts: Vec<u32> = cuts.into_iter().collect();
        let pieces: Vec<(u32, u32)> = cuts
            .windows(2)
            .filter(|piece| spans.iter().any(|s| s.start <= piece[0] && piece[1] <= s.end))
            .map(|piece| (piece[0], piece[1]))
            .collect();
        let mut prev_chained = false;
        for (i, &piece) in pieces.iter().enumerate() {
            let run_index = runs.len() as u32 + 1;
            if !prev_chained {
                chain_heads.push(run_index);
            }
            let next_chained = pieces.get(i + 1).is_some_and(|&next| should_chain(spans, piece, next));
            runs.push(TextRun {
                coord: RunCoord {
                    replica,
                    clock: piece.0,
                },
                length: piece.1 - piece.0,
                anchor: RunCoord {
                    replica: ours,
                    clock: style_clock,
                },
                tombstone: true,
                sequence: Vec::new(),
            });
            chained_to_next.push(next_chained);
            prev_chained = next_chained;
        }
    }
    let our_counters = &mut doc.replicas[ours as usize - 1].counters;
    set_counter(our_counters, 1, style_clock.saturating_add(1));
    let length = len16(&doc.text) as u32;
    if length > 0 {
        let clock = our_counters[0];
        chain_heads.push(runs.len() as u32 + 1);
        runs.push(TextRun {
            coord: RunCoord { replica: ours, clock },
            length,
            anchor: RunCoord {
                replica: ours,
                clock: 0,
            },
            tombstone: false,
            sequence: Vec::new(),
        });
        chained_to_next.push(false);
        our_counters[0] = clock
            .checked_add(length)
            .ok_or_else(|| invalid("Our replica's clock is out of range"))?;
    }
    // Each chain starts from the origin and ends at the sentinel.
    let end = runs.len() as u32 + 1;
    for (i, (run, &chained)) in runs.iter_mut().zip(&chained_to_next).enumerate() {
        let next = if chained { i as u32 + 2 } else { end };
        run.sequence = vec![next];
    }
    doc.runs = initial_runs();
    if !chain_heads.is_empty() {
        doc.runs[0].sequence = chain_heads;
    }
    doc.runs.splice(1..1, runs);
    Ok(())
}

/// `styleClockSeed`.
fn style_clock_seed(doc: &NoteDocument, replica_index: u32) -> Result<u32> {
    let Some(our) = doc.replicas.get(replica_index as usize - 1) else {
        return Err(invalid("Replica entry is missing while seeding the style clock"));
    };
    let zero = vec![0u8; 16];
    let mut max_clock: i64 = -1;
    let mut max_holder: Option<&Vec<u8>> = None;
    for run in &doc.runs {
        if run.anchor.replica == 0 {
            continue;
        }
        let holder = doc
            .replicas
            .get(run.anchor.replica as usize - 1)
            .map(|r| &r.id)
            .unwrap_or(&zero);
        let clock = i64::from(run.anchor.clock);
        if clock > max_clock || (clock == max_clock && max_holder.is_some_and(|m| compare_bytes(holder, m) > 0)) {
            max_clock = clock;
            max_holder = Some(holder);
        }
    }
    let mut seed: i64 = 0;
    if let Some(holder) = max_holder {
        seed = max_clock + i64::from(compare_bytes(holder, &our.id) >= 0);
    }
    Ok(seed.max(i64::from(our.counters.get(1).copied().unwrap_or(0))) as u32)
}

/// Byte-lexicographic comparison (`compareBytes`), returning JS's sign.
pub(crate) fn compare_bytes(a: &[u8], b: &[u8]) -> i64 {
    for (x, y) in a.iter().zip(b) {
        if x != y {
            return i64::from(*x) - i64::from(*y);
        }
    }
    a.len() as i64 - b.len() as i64
}

/// `adjustAttributeRuns` (note bodies; `attachment_aware`) and the cell
/// variant used for table cells (which grows any run, attachment or not).
pub(crate) fn adjust_attribute_runs(
    runs: &mut Vec<AttributeRun>,
    start: usize,
    delete_length: usize,
    insert_length: usize,
    attachment_aware: bool,
    short_message: &str,
) -> Result<()> {
    let end = start + delete_length;
    let mut out: Vec<AttributeRun> = Vec::new();
    let mut visible = 0usize;
    for run in runs.iter() {
        let run_start = visible;
        let run_end = visible + run.len() as usize;
        visible = run_end;
        let overlap = (end.min(run_end) as i64 - start.max(run_start) as i64).max(0) as usize;
        if run.len() as usize > overlap {
            let mut piece = run.clone();
            piece.length = Some(run.len() - overlap as u32);
            out.push(piece);
        }
    }
    if visible < end {
        return Err(invalid(short_message));
    }

    if insert_length > 0 {
        let insert_length = insert_length as u32;
        let mut grown = false;
        let mut run_end = 0usize;
        for i in 0..out.len() {
            run_end += out[i].len() as usize;
            if start <= run_end {
                if !attachment_aware || out[i].attachment_info.is_none() {
                    out[i].length = Some(out[i].len() + insert_length);
                } else {
                    let mut piece = out[i].clone();
                    piece.attachment_info = None;
                    piece.length = Some(insert_length);
                    out.insert(if start == run_end { i + 1 } else { i }, piece);
                }
                grown = true;
                break;
            }
        }
        if !grown {
            match out.last_mut() {
                Some(last) if !attachment_aware || last.attachment_info.is_none() => {
                    last.length = Some(last.len() + insert_length);
                }
                Some(last) => {
                    let mut piece = last.clone();
                    piece.attachment_info = None;
                    piece.length = Some(insert_length);
                    out.push(piece);
                }
                None => out.push(AttributeRun::with_length(insert_length)),
            }
        }
    }
    *runs = out;
    Ok(())
}

// --- validation ------------------------------------------------------------

/// `validateDocumentInvariants`: `Err` with icloud-md's message when the runs
/// don't describe the text.
pub fn validate_document_invariants(doc: &NoteDocument) -> Result<()> {
    let text_length = len16(&doc.text) as u64;
    let visible = visible_length(&doc.runs);
    if visible != text_length {
        return Err(invalid(format!(
            "Visible run lengths ({visible}) do not match note text length ({text_length}) - refusing to touch this note"
        )));
    }
    let attribute_length: u64 = doc.attribute_runs.iter().map(|r| u64::from(r.len())).sum();
    if attribute_length != text_length {
        return Err(invalid(format!(
            "Attribute run lengths ({attribute_length}) do not match note text length ({text_length}) - refusing to touch this note"
        )));
    }
    for run in &doc.runs {
        if run_is_sentinel(run) {
            continue;
        }
        if run.coord.replica as usize > doc.replicas.len() {
            return Err(invalid(format!(
                "Run references replica {} outside the replica table - refusing to touch this note",
                run.coord.replica
            )));
        }
        if run.coord.replica != 0 {
            let clock = doc.replicas[run.coord.replica as usize - 1]
                .counters
                .first()
                .copied()
                .unwrap_or(0);
            if u64::from(run.coord.clock) + u64::from(run.length) > u64::from(clock) {
                return Err(invalid(format!(
                    "Run clocks exceed replica {}'s counter ({}+{} > {clock}) - refusing to touch this note",
                    run.coord.replica, run.coord.clock, run.length
                )));
            }
        }
    }
    validate_child_edges(&doc.runs, "note")
}

/// `validateChildEdges`.
pub fn validate_child_edges(runs: &[TextRun], what: &str) -> Result<()> {
    for (index, run) in runs.iter().enumerate() {
        if run_is_sentinel(run) {
            continue;
        }
        if run.sequence.is_empty() {
            return Err(invalid(format!(
                "Run {index} has no child edge - refusing to touch this {what}"
            )));
        }
        for &child in &run.sequence {
            if child as usize <= index || child as usize >= runs.len() {
                return Err(invalid(format!(
                    "Run {index} has a child edge to {child}, outside the forward range - refusing to touch this {what}"
                )));
            }
        }
    }
    Ok(())
}
