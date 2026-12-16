//! Embedded objects: attachment references, embed slots, inline embed
//! markers, the unknown-content banner, and the push-side embed plan.
//! Originally derived from icloud-md. Offsets are UTF-16 code units.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::Result;
use super::attach::uti_for_file_name;
use super::proto::topotext;
use super::text::decode_note_string;
use crate::js::{
    decode_uri_component, encode_uri_component, from_utf16, is_whitespace16, posix, starts_with_at, utf16,
};
use crate::md::check::TABLE_TAKEN_OUT;
use crate::md::table::{MarkdownTableBlock, find_markdown_table_blocks, match_tables};

/// U+FFFC, one per embed in a note's visible text.
pub const OBJECT_REPLACEMENT_CHARACTER: char = '\u{FFFC}';
pub(crate) const ORC: u16 = OBJECT_REPLACEMENT_CHARACTER as u16;

/// UTI marking an `Attachment` record as a table sub-document.
pub const TABLE_UTI: &str = "com.apple.notes.table";

/// `AttachmentReference`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentReference {
    /// Also the CloudKit recordName of the `Attachment` record.
    pub attachment_identifier: String,
    pub type_uti: String,
}

/// `EmbedSlot`: one U+FFFC placeholder's embed, in document order.
/// Serializes like the TS union (`{kind: "attachment", ref}` /
/// `{kind: "unknown", typeUti?}`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "EmbedSlotJson", into = "EmbedSlotJson")]
pub enum EmbedSlot {
    Attachment(AttachmentReference),
    /// Placeholder whose `attachmentInfo` run was absent or incomplete.
    Unknown {
        type_uti: Option<String>,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum EmbedSlotJson {
    Attachment {
        #[serde(rename = "ref")]
        reference: AttachmentReference,
    },
    Unknown {
        #[serde(rename = "typeUti", default, skip_serializing_if = "Option::is_none")]
        type_uti: Option<String>,
    },
}

impl From<EmbedSlotJson> for EmbedSlot {
    fn from(j: EmbedSlotJson) -> Self {
        match j {
            EmbedSlotJson::Attachment { reference } => EmbedSlot::Attachment(reference),
            EmbedSlotJson::Unknown { type_uti } => EmbedSlot::Unknown { type_uti },
        }
    }
}

impl From<EmbedSlot> for EmbedSlotJson {
    fn from(slot: EmbedSlot) -> Self {
        match slot {
            EmbedSlot::Attachment(reference) => EmbedSlotJson::Attachment { reference },
            EmbedSlot::Unknown { type_uti } => EmbedSlotJson::Unknown { type_uti },
        }
    }
}

/// `EmbedMarkerContent`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmbedMarkerContent {
    pub type_uti: Option<String>,
    pub attachment_identifier: Option<String>,
}

/// `ParsedEmbedMarker` (offsets in UTF-16 units). `type_uti` is `"unknown"`
/// when the marker has no `type` attribute, as in TS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedEmbedMarker {
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub type_uti: String,
    pub attachment_identifier: Option<String>,
}

/// `MatchedTableBlock`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchedTableBlock {
    pub reference: AttachmentReference,
    pub block: MarkdownTableBlock,
}

/// `EmbedRepresentationPlan`; `Err(reason)` is `{ok: false, reason}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbedRepresentation {
    /// The local text with every marker and table block replaced by U+FFFC.
    pub reconstructed_body_text: String,
    /// Table slots in document order.
    pub tables: Vec<MatchedTableBlock>,
    /// Attachment links that stand for no embed the note has: files to add
    /// as new attachments. Each one's U+FFFC is in the text too.
    pub new_links: Vec<NewAttachmentLink>,
    /// Table blocks that stand for no table the note has: tables to add.
    /// Each one's U+FFFC is in the text too.
    pub new_tables: Vec<NewTable>,
    /// The note's file attachments whose link is gone from the text
    /// entirely, as indexes into the note's embed slots (ascending): the
    /// attachments to remove. None has a U+FFFC in the text.
    pub removed_slots: Vec<usize>,
}

/// A link of the kind pull writes for a file attachment,
/// `[name](attachments/file)` or `![name](attachments/file)`, found in a
/// note's text (offsets in UTF-16 units).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentLink {
    /// Where the link starts, its `!` included.
    pub start: usize,
    pub end: usize,
    /// Where its `[` is.
    pub bracket: usize,
    /// The link as written.
    pub text: String,
    /// Its target as written (percent-encoded), `attachments/...`.
    pub href: String,
}

/// An [`AttachmentLink`] to a file that is not an attachment of the note yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAttachmentLink {
    /// Which of the reconstructed text's U+FFFC placeholders is this
    /// link's, counting from 0.
    pub slot_index: usize,
    pub text: String,
    pub href: String,
}

/// A table block that is no table of the note yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTable {
    /// As [`NewAttachmentLink::slot_index`].
    pub slot_index: usize,
    pub grid: Vec<Vec<String>>,
}

/// The first line of the banner engines up to 0.11 wrote above a note whose
/// embeds they couldn't place (and kept read-only). A file that still has
/// it is refused until a pull writes the note again.
const ADMONITION_HEADER: &str = "> [!danger] Unparsed content";

/// `decodeNoteEmbedSlots`: `Ok(None)` when the runs overshoot the text.
pub fn decode_note_embed_slots(compressed: &[u8]) -> Result<Option<Vec<EmbedSlot>>> {
    Ok(embed_slots_of(&decode_note_string(compressed)?))
}

/// The pure part of `decodeNoteEmbedSlots`, on an already-decoded string.
/// `None` when the runs overshoot the text. An attachment's run that is not
/// one U+FFFC (longer, or on other text) can't be placed: each U+FFFC under
/// it is an unknown embed, and the run's text is [`unplaced_content`].
pub fn embed_slots_of(s: &topotext::String) -> Option<Vec<EmbedSlot>> {
    let text = utf16(s.string.as_deref().unwrap_or(""));
    // (info, placed: a lone U+FFFC's own run)
    let mut info_by_offset: HashMap<usize, (&topotext::AttachmentInfo, bool)> = HashMap::new();
    let mut offset = 0usize;
    for run in &s.attribute_run {
        if let Some(info) = &run.attachment_info {
            let placed = run.len() == 1 && text.get(offset) == Some(&ORC);
            for at in offset..offset + run.len() as usize {
                info_by_offset.insert(at, (info, placed));
            }
        }
        offset += run.len() as usize;
    }
    if offset > text.len() {
        return None;
    }
    let mut slots = Vec::new();
    for (i, &unit) in text.iter().enumerate() {
        if unit != ORC {
            continue;
        }
        let (info, placed) = match info_by_offset.get(&i) {
            Some(&(info, placed)) => (Some(info), placed),
            None => (None, false),
        };
        match info {
            Some(info) if placed && info.attachment_identifier.is_some() && info.type_uti.is_some() => {
                slots.push(EmbedSlot::Attachment(AttachmentReference {
                    attachment_identifier: info.attachment_identifier.clone().unwrap_or_default(),
                    type_uti: info.type_uti.clone().unwrap_or_default(),
                }))
            }
            _ => slots.push(EmbedSlot::Unknown {
                type_uti: info.and_then(|info| info.type_uti.clone()),
            }),
        }
    }
    Some(slots)
}

/// Where (UTF-16 `start..end` in the note's text) an attachment's run is
/// not a lone U+FFFC, in order: content this tool can't place. Its text is
/// written as it is (each U+FFFC in it as an unknown embed's marker), and
/// push refuses an edit that changes it.
pub fn unplaced_content(attribute_runs: &[topotext::AttributeRun], text: &[u16]) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    for run in attribute_runs {
        let range = offset..offset + run.len() as usize;
        offset = range.end;
        if run.attachment_info.is_some() && !(range.len() == 1 && text.get(range.start) == Some(&ORC)) {
            out.push(range);
        }
    }
    out
}

/// icloud-md's list, and the names Apple gives GIF and WebP files, which
/// Apple Notes shows in the note as it does any other image.
const IMAGE_UTIS: [&str; 8] = [
    "public.jpeg",
    "public.png",
    "public.heic",
    "public.tiff",
    "public.gif",
    "public.webp",
    "com.compuserve.gif",
    "org.webmproject.webp",
];

/// `isImageUti`.
pub fn is_image_uti(type_uti: &str) -> bool {
    IMAGE_UTIS.contains(&type_uti)
}

/// `isTableUti`.
pub fn is_table_uti(type_uti: &str) -> bool {
    type_uti == TABLE_UTI
}

/// Whether `text` holds something written as a link into `attachments/`
/// (`hasAttachmentReference`), readable as an attachment link or not.
pub fn has_attachment_reference(text: &str) -> bool {
    let scan = scan_attachment_links(&utf16(text));
    !scan.links.is_empty() || !scan.unreadable.is_empty()
}

/// Every attachment link in `text`, in order: an unescaped `[`, the link
/// text (no unescaped `[` in it) up to the first unescaped `]` on the same
/// line, then
/// `(attachments/...)` with no space or line break in it. A `!` right
/// before the `[` of a link to an image belongs to the link.
pub fn find_attachment_links(text: &str) -> Vec<AttachmentLink> {
    scan_attachment_links(&utf16(text)).links
}

struct AttachmentLinkScan {
    links: Vec<AttachmentLink>,
    /// Where a `[` opens something that points into `attachments/` and is
    /// not a link as above (its text runs over a line break, or its target
    /// holds a space or never closes).
    unreadable: Vec<usize>,
}

fn scan_attachment_links(units: &[u16]) -> AttachmentLinkScan {
    let is = |at: usize, c: u8| units.get(at) == Some(&u16::from(c));
    let target = utf16("(attachments/");
    let mut scan = AttachmentLinkScan {
        links: Vec::new(),
        unreadable: Vec::new(),
    };
    // Where the last backslash-escaped character is: it is the note's own
    // text, whatever follows it.
    let mut escaped = None;
    let mut i = 0usize;
    while i < units.len() {
        if is(i, b'\\') {
            escaped = Some(i + 1);
            i += 2;
            continue;
        }
        if !is(i, b'[') {
            i += 1;
            continue;
        }
        // The link text runs to the first `]`. Another `[` before it opens
        // the link instead ("[fig [a.pdf](attachments/a.pdf)]"): this one
        // is the note's own text.
        let mut close = i + 1;
        let mut one_line = true;
        while close < units.len() && !is(close, b']') && !is(close, b'[') {
            one_line = one_line && !is(close, b'\n');
            close += if is(close, b'\\') { 2 } else { 1 };
        }
        if !is(close, b']') || !units[close + 1..].starts_with(&target) {
            i += 1;
            continue;
        }
        let href_start = close + 1 + target.len();
        if is(href_start, b')') {
            // `attachments/` itself: no file is named.
            i += 1;
            continue;
        }
        // The target runs to the `)` that closes the link: parentheses
        // inside it pair up ("photo (1).png"), as Markdown reads them.
        let mut depth = 0usize;
        let mut length = None;
        for (at, &unit) in units[href_start..].iter().enumerate() {
            if unit == u16::from(b'(') {
                depth += 1;
            } else if unit == u16::from(b')') {
                if depth == 0 {
                    length = Some(at);
                    break;
                }
                depth -= 1;
            } else if is_whitespace16(unit) {
                break;
            }
        }
        let (Some(length), true) = (length, one_line) else {
            scan.unreadable.push(i);
            i = href_start;
            continue;
        };
        let end = href_start + length + 1;
        let href = from_utf16(&units[close + 2..end - 1]);
        // Only an image's link is written with a `!`: before any other
        // file's, or escaped (`\\!`), it is the note's own text.
        let embedded = i > 0 && is(i - 1, b'!') && escaped != Some(i - 1) && is_image_uti(uti_for_file_name(&href));
        let start = if embedded { i - 1 } else { i };
        scan.links.push(AttachmentLink {
            start,
            end,
            bracket: i,
            text: from_utf16(&units[start..end]),
            href,
        });
        i = end;
    }
    scan
}

/// Whether an attachment link to `link_path` (a path from the note's
/// directory, `attachments/...`) is anywhere in the text, however it is
/// spelled: with or without the `!`, with any link text.
pub fn has_attachment_link_to(text: &str, link_path: &str) -> bool {
    links_to(&utf16(text), link_path)
}

fn links_to(units: &[u16], link_path: &str) -> bool {
    scan_attachment_links(units)
        .links
        .iter()
        .any(|link| link.href == link_path || decode_uri_component(&link.href).as_deref() == Some(link_path))
}

/// The two ways the link pull writes for `relative_file` may be spelled:
/// as [`format_attachment_markdown`] writes it now, and as it did before it
/// escaped the link text.
pub fn attachment_link_spellings(reference: &AttachmentReference, relative_file: &str) -> [String; 2] {
    [
        format_attachment_markdown(reference, relative_file),
        unescaped_attachment_markdown(reference, relative_file),
    ]
}

/// `formatAttachmentMarkdown`. The link text is the file name, from the
/// server: `[`, `]` and `\` are escaped so it can't end the link early or
/// open another, and a line break, which would end it, reads as a space.
pub fn format_attachment_markdown(reference: &AttachmentReference, relative_file: &str) -> String {
    let mut display_name = String::new();
    for c in posix::basename(relative_file).chars() {
        match c {
            '[' | ']' | '\\' => {
                display_name.push('\\');
                display_name.push(c);
            }
            '\n' | '\r' => display_name.push(' '),
            _ => display_name.push(c),
        }
    }
    attachment_link(reference, relative_file, &display_name)
}

/// The link [`format_attachment_markdown`] wrote before it escaped the
/// link text, which push still takes for the attachment.
fn unescaped_attachment_markdown(reference: &AttachmentReference, relative_file: &str) -> String {
    attachment_link(reference, relative_file, posix::basename(relative_file))
}

fn attachment_link(reference: &AttachmentReference, relative_file: &str, display_name: &str) -> String {
    let mut href = relative_file
        .split('/')
        .map(encode_uri_component)
        .collect::<Vec<_>>()
        .join("/");
    // Parentheses that don't pair up would end the link early.
    if !parentheses_pair_up(&href) {
        href = href.replace('(', "%28").replace(')', "%29");
    }
    if is_image_uti(&reference.type_uti) {
        format!("![{display_name}]({href})")
    } else {
        format!("[{display_name}]({href})")
    }
}

fn parentheses_pair_up(text: &str) -> bool {
    let mut depth = 0usize;
    for c in text.chars() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return false,
            ')' => depth -= 1,
            _ => {}
        }
    }
    depth == 0
}

/// `renderPlaceholders`: substitute each U+FFFC in order.
pub fn render_placeholders(body_text: &str, replacements: &[Option<String>]) -> String {
    if replacements.is_empty() {
        return body_text.to_string();
    }
    let mut index = 0usize;
    let mut out = String::with_capacity(body_text.len());
    for c in body_text.chars() {
        if c == OBJECT_REPLACEMENT_CHARACTER {
            match replacements.get(index).and_then(|r| r.as_deref()) {
                Some(replacement) => out.push_str(replacement),
                None => out.push(OBJECT_REPLACEMENT_CHARACTER),
            }
            index += 1;
        } else {
            out.push(c);
        }
    }
    out
}

/// `hasUnknownContentMarker`.
pub fn has_unknown_content_marker(text: &str) -> bool {
    text.contains(ADMONITION_HEADER)
}

fn embed_label(type_: &str) -> Option<&'static str> {
    Some(match type_ {
        "com.apple.notes.gallery" => "gallery",
        "com.apple.drawing.2" | "com.apple.drawing" => "drawing",
        "com.apple.paper" => "paper document",
        "com.apple.notes.table" => "table",
        "public.url" => "link preview",
        _ => return None,
    })
}

const UNKNOWN_TYPE: &str = "unknown";

/// `formatEmbedMarker`.
pub fn format_embed_marker(content: &EmbedMarkerContent) -> String {
    let type_ = content.type_uti.as_deref().unwrap_or(UNKNOWN_TYPE);
    let label = match embed_label(type_) {
        Some(label) => label,
        None if content.type_uti.is_none() => "unidentified embed",
        None => type_,
    };
    let id_attribute = content
        .attachment_identifier
        .as_ref()
        .map(|id| format!(" id=\"{id}\""))
        .unwrap_or_default();
    format!("<apple-embed type=\"{type_}\"{id_attribute}>{label}</apple-embed>")
}

fn is_word_unit(unit: u16) -> bool {
    unit < 0x80 && (unit as u8).is_ascii_alphanumeric() || unit == u16::from(b'_')
}

/// `/\b<name>="([^"]*)"/.exec(attributes)?.[1]`.
fn attribute_value(attributes: &[u16], name: &str) -> Option<String> {
    let prefix = format!("{name}=\"");
    let prefix_len = utf16(&prefix).len();
    for i in 0..attributes.len() {
        if i > 0 && is_word_unit(attributes[i - 1]) {
            continue;
        }
        if !starts_with_at(attributes, i, &prefix) {
            continue;
        }
        let value_start = i + prefix_len;
        if let Some(len) = attributes[value_start..].iter().position(|&u| u == u16::from(b'"')) {
            return Some(from_utf16(&attributes[value_start..value_start + len]));
        }
    }
    None
}

/// `parseEmbedMarkers`: every
/// `/<apple-embed\b([^>]*)>([^<]*)<\/apple-embed>/g` match, in order.
pub fn parse_embed_markers(text: &str) -> Vec<ParsedEmbedMarker> {
    let units = utf16(text);
    let open = utf16("<apple-embed");
    let close = utf16("</apple-embed>");
    let mut markers = Vec::new();
    let mut i = 0usize;
    while i < units.len() {
        let try_match = || -> Option<(usize, usize, usize)> {
            if !starts_with_at(&units, i, "<apple-embed") {
                return None;
            }
            let after_name = i + open.len();
            if units.get(after_name).is_some_and(|&u| is_word_unit(u)) {
                return None;
            }
            let gt = after_name + units[after_name..].iter().position(|&u| u == u16::from(b'>'))?;
            let lt = gt + 1 + units[gt + 1..].iter().position(|&u| u == u16::from(b'<'))?;
            if units[lt..].starts_with(&close) {
                Some((after_name, gt, lt + close.len()))
            } else {
                None
            }
        };
        match try_match() {
            Some((attributes_start, gt, end)) => {
                let attributes = &units[attributes_start..gt];
                markers.push(ParsedEmbedMarker {
                    start: i,
                    end,
                    text: from_utf16(&units[i..end]),
                    type_uti: attribute_value(attributes, "type").unwrap_or_else(|| UNKNOWN_TYPE.to_string()),
                    attachment_identifier: attribute_value(attributes, "id"),
                });
                i = end;
            }
            None => i += 1,
        }
    }
    markers
}

/// `hasEmbedMarker`: `/<apple-embed\b/`.
pub fn has_embed_marker(text: &str) -> bool {
    const OPEN: &str = "<apple-embed";
    text.match_indices(OPEN).any(|(at, _)| {
        !text
            .as_bytes()
            .get(at + OPEN.len())
            .is_some_and(|&byte| byte.is_ascii_alphanumeric() || byte == b'_')
    })
}

struct LocalRepresentation {
    start: usize,
    end: usize,
    table: Option<MatchedTableBlock>,
    /// Its placeholder goes a blank line below the line above it, which
    /// Markdown reads as syntax there (`md::render` writes one too).
    separated: bool,
}

/// What [`finish_embed_plan`] adds to a note.
enum NewEmbed {
    Link(AttachmentLink),
    Table(MarkdownTableBlock),
}

/// `planEmbedRepresentations`. `tracked_file_attachments` maps each file
/// attachment this note tracks to its link path from the note's directory:
/// the link pull wrote for it stands for the attachment, as a marker does.
/// Any other attachment link (outside a table or marker) is a file to add:
/// it becomes a placeholder too, and is listed in `new_links`. A tracked
/// file attachment no link names any more is one to remove
/// (`removed_slots`); its link changed or moved is refused.
///
/// `known_text` is the note's text as iCloud has it: a table block that is
/// none of its tables, as edited here ([`match_tables`]), is one to add
/// (`new_tables`).
pub fn plan_embed_representations(
    local_text: &str,
    slots: &[EmbedSlot],
    tracked_file_attachments: &HashMap<String, String>,
    known_text: &str,
) -> std::result::Result<EmbedRepresentation, String> {
    let units = utf16(local_text);
    let markers = parse_embed_markers(local_text);
    let marker_ids: HashSet<&str> = markers
        .iter()
        .filter_map(|m| m.attachment_identifier.as_deref())
        .collect();
    let is_table_block = |slot: &&EmbedSlot| {
        matches!(slot, EmbedSlot::Attachment(a)
            if is_table_uti(&a.type_uti) && !marker_ids.contains(a.attachment_identifier.as_str()))
    };
    let table_count = slots.iter().filter(is_table_block).count();
    let table_blocks = find_markdown_table_blocks(local_text);
    let here = table_blocks.len();
    if here < table_count {
        return Err(format!("{TABLE_TAKEN_OUT} - put the table back"));
    }
    let known_blocks = if here > table_count && table_count > 0 {
        find_markdown_table_blocks(known_text)
    } else {
        // Every block is the note's own, or every one is new.
        table_blocks[..table_count].to_vec()
    };
    let (own_tables, new_tables) = match match_tables(&known_blocks, table_blocks) {
        Some(matched) if known_blocks.len() == table_count => matched,
        _ => {
            return Err(format!(
                "can't tell which of the {here} tables here are the {table_count} the note has in iCloud - run \
                 \"pull\" first, and then add the new ones"
            ));
        }
    };
    let mut own_tables = own_tables.into_iter();
    let line_start_offsets = line_starts(&units);

    let mut representations: Vec<LocalRepresentation> = Vec::new();
    let mut removed_slots: Vec<usize> = Vec::new();
    let mut marker_cursor = 0usize;

    for (slot_index, slot) in slots.iter().enumerate() {
        let marker_content = match slot {
            EmbedSlot::Unknown { type_uti } => EmbedMarkerContent {
                type_uti: type_uti.clone(),
                attachment_identifier: None,
            },
            EmbedSlot::Attachment(reference) if marker_ids.contains(reference.attachment_identifier.as_str()) => {
                EmbedMarkerContent {
                    type_uti: Some(reference.type_uti.clone()),
                    attachment_identifier: Some(reference.attachment_identifier.clone()),
                }
            }
            EmbedSlot::Attachment(reference) => {
                if is_table_uti(&reference.type_uti) {
                    let Some(block) = own_tables.next() else {
                        return Err("the note's tables couldn't be matched to those in iCloud".into());
                    };
                    let (start, end) = block_range(&block, &line_start_offsets, units.len());
                    representations.push(LocalRepresentation {
                        start,
                        end,
                        table: Some(MatchedTableBlock {
                            reference: reference.clone(),
                            block,
                        }),
                        separated: false,
                    });
                    continue;
                }
                if let Some(link_path) = tracked_file_attachments.get(&reference.attachment_identifier) {
                    let from = representations.last().map_or(0, |r| r.end);
                    let find = |link: Vec<u16>| {
                        (from..=units.len().saturating_sub(link.len()))
                            .find(|&i| units.len() >= link.len() && units[i..i + link.len()] == link[..])
                            .map(|start| (start, link.len()))
                    };
                    let written = format_attachment_markdown(reference, link_path);
                    let unescaped = unescaped_attachment_markdown(reference, link_path);
                    // A GIF or WebP pulled before those counted as images is
                    // still linked as a file, without the `!`.
                    let as_file = |link: &str| link.strip_prefix('!').and_then(|link| find(utf16(link)));
                    // A name whose parentheses don't pair up was linked with
                    // them as they are, before they were percent-encoded.
                    let bare_parentheses = |link: &str| {
                        (link.contains("%28") || link.contains("%29"))
                            .then(|| link.replace("%28", "(").replace("%29", ")"))
                            .and_then(|link| find(utf16(&link)))
                    };
                    let Some((start, length)) = find(utf16(&written))
                        .or_else(|| find(utf16(&unescaped)))
                        .or_else(|| as_file(&written))
                        .or_else(|| as_file(&unescaped))
                        .or_else(|| bare_parentheses(&written))
                        .or_else(|| bare_parentheses(&unescaped))
                    else {
                        if !links_to(&units, link_path) {
                            // No link to the file is left: the attachment is
                            // taken out of the note.
                            removed_slots.push(slot_index);
                            continue;
                        }
                        return Err(format!(
                            "the link to the attachment \"{}\" was changed or moved - attachments can only be moved in \
                         Notes itself; put the link back as it was, or remove it entirely to remove the attachment \
                         from the note",
                            posix::basename(link_path)
                        ));
                    };
                    representations.push(LocalRepresentation {
                        start,
                        end: start + length,
                        table: None,
                        separated: false,
                    });
                    continue;
                }
                return Err(format!(
                    "the embed marker for \"{}\" ({}) is missing - markers must be left exactly as this tool wrote them",
                    reference.type_uti, reference.attachment_identifier
                ));
            }
        };

        let expected = format_embed_marker(&marker_content);
        let Some(marker) = markers.get(marker_cursor) else {
            return Err(format!(
                "an embed marker is missing (expected {expected}) - markers must be left exactly as this tool wrote them"
            ));
        };
        marker_cursor += 1;
        if marker.text != expected {
            return Err(format!(
                "an embed marker was edited or is out of order (found {}, expected {expected}) - markers must be left exactly as this tool wrote them",
                marker.text
            ));
        }
        representations.push(LocalRepresentation {
            start: marker.start,
            end: marker.end,
            table: None,
            separated: false,
        });
    }

    if let Some(extra) = markers.get(marker_cursor) {
        return Err(format!(
            "found an embed marker with nothing behind it ({}) - this tool can't create embeds; remove it",
            extra.text
        ));
    }
    let mut previous_end: i64 = -1;
    for representation in &representations {
        if (representation.start as i64) < previous_end {
            return Err(
                "embed markers and tables appear out of document order - markers must stay where this tool wrote them"
                    .into(),
            );
        }
        previous_end = representation.end as i64;
    }

    finish_embed_plan(units, representations, removed_slots, new_tables)
}

/// The plan of a note that has no embeds yet (a new note's file): its
/// attachment links are the files to add, and its tables are new.
pub fn plan_new_embeds(local_text: &str) -> std::result::Result<EmbedRepresentation, String> {
    let tables = find_markdown_table_blocks(local_text);
    finish_embed_plan(utf16(local_text), Vec::new(), Vec::new(), tables)
}

/// Whether `text` may hold something to add to its note: a file to attach,
/// or a table.
pub fn may_add_embeds(text: &str) -> bool {
    has_attachment_reference(text) || !find_markdown_table_blocks(text).is_empty()
}

/// Where each line of `units` starts.
fn line_starts(units: &[u16]) -> Vec<usize> {
    let after = |(i, &unit): (usize, &u16)| (unit == u16::from(b'\n')).then_some(i + 1);
    std::iter::once(0)
        .chain(units.iter().enumerate().filter_map(after))
        .collect()
}

/// Where `block` starts and ends in a text of `length` units, without its
/// last line's break.
fn block_range(block: &MarkdownTableBlock, line_starts: &[usize], length: usize) -> (usize, usize) {
    let start = line_starts.get(block.start_line).copied().unwrap_or(length);
    let end = line_starts
        .get(block.end_line)
        .map_or(length, |next_line| next_line - 1);
    (start, end)
}

/// Adds the attachment links and the tables that stand for no existing embed
/// to `representations` (the existing ones, in order) and puts a placeholder
/// in place of each.
fn finish_embed_plan(
    units: Vec<u16>,
    representations: Vec<LocalRepresentation>,
    removed_slots: Vec<usize>,
    new_tables: Vec<MarkdownTableBlock>,
) -> std::result::Result<EmbedRepresentation, String> {
    let existing = representations.len();
    let line_starts = line_starts(&units);
    let tables: Vec<(LocalRepresentation, Option<NewEmbed>)> = new_tables
        .into_iter()
        .map(|block| {
            let (start, end) = block_range(&block, &line_starts, units.len());
            let representation = LocalRepresentation {
                start,
                end,
                table: None,
                separated: block.below_item,
            };
            (representation, Some(NewEmbed::Table(block)))
        })
        .collect();
    let scan = scan_attachment_links(&units);
    // One inside a table or a marker is that embed's own text.
    let covered = |at: usize| {
        let mut all = representations.iter().chain(tables.iter().map(|(r, _)| r));
        all.any(|r| at >= r.start && at < r.end)
    };
    if scan.unreadable.iter().any(|&at| !covered(at)) {
        return Err(
            "contains an \"attachments/...\" reference that isn't written the way this tool writes attachment \
             links, like [plan.pdf](attachments/plan.pdf) - rewrite it that way, or remove it"
                .into(),
        );
    }
    let new: Vec<AttachmentLink> = scan.links.into_iter().filter(|link| !covered(link.bracket)).collect();
    // (representation, what it adds)
    let mut all: Vec<(LocalRepresentation, Option<NewEmbed>)> =
        representations.into_iter().map(|r| (r, None)).collect();
    all.extend(tables);
    for link in new {
        all.push((
            LocalRepresentation {
                start: link.start,
                end: link.end,
                table: None,
                separated: false,
            },
            Some(NewEmbed::Link(link)),
        ));
    }
    // Stable: the existing ones keep their order among themselves.
    all.sort_by_key(|(r, _)| r.start);
    if all.len() > existing {
        let mut previous_end = 0usize;
        for (representation, _) in &all {
            if representation.start < previous_end {
                return Err(
                    "an attachment link overlaps an embed marker, a table or another attachment's link - \
                     put it on a line of its own"
                        .into(),
                );
            }
            previous_end = representation.end;
        }
    }
    let mut new_links = Vec::new();
    let mut new_tables = Vec::new();
    let mut representations = Vec::with_capacity(all.len());
    for (slot_index, (representation, adds)) in all.into_iter().enumerate() {
        match adds {
            Some(NewEmbed::Link(AttachmentLink { text, href, .. })) => {
                new_links.push(NewAttachmentLink { slot_index, text, href })
            }
            Some(NewEmbed::Table(MarkdownTableBlock { grid, .. })) => new_tables.push(NewTable { slot_index, grid }),
            None => {}
        }
        representations.push(representation);
    }

    let mut reconstructed = units;
    for representation in representations.iter().rev() {
        // `slice(0, start) + ORC + slice(end)`, clamped like JS.
        let start = representation.start.min(reconstructed.len());
        let end = representation.end.min(reconstructed.len());
        let mut next = reconstructed[..start].to_vec();
        if representation.separated {
            next.push(u16::from(b'\n'));
        }
        next.push(ORC);
        next.extend_from_slice(&reconstructed[end..]);
        reconstructed = next;
    }

    Ok(EmbedRepresentation {
        reconstructed_body_text: from_utf16(&reconstructed),
        tables: representations.into_iter().filter_map(|r| r.table).collect(),
        new_links,
        new_tables,
        removed_slots,
    })
}
