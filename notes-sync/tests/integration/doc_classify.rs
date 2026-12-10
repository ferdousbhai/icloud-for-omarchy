//! Decoding a Note record and classifying what it holds. Originally derived from icloud-md's tests.

use crate::common;

use common::reference;

use icloud_notes_sync::cloudkit::{CloudKitRecord, FieldValue};
use icloud_notes_sync::doc::decode::{
    ClassifyOptions, DecodedNote, NoteDecodeResult, OVERSHOOTING_RUNS_REASON, UnsyncableReason, classify_note_record,
};
use icloud_notes_sync::doc::embeds::EmbedSlot;
use icloud_notes_sync::doc::format::ParagraphKind;
use icloud_notes_sync::doc::proto::topotext::{self, AttachmentInfo, AttributeRun, ParagraphStyle};
use icloud_notes_sync::doc::proto::{Message, versioned_document};
use icloud_notes_sync::doc::text::compress_note_document;
use icloud_notes_sync::js::{base64_encode, len16, slice16};
use icloud_notes_sync::vault::state::TitleMode;
use serde_json::{Value, json};

const AUDIO_ATTACHMENT_TEXT_DATA: &str = "H4sIAAAAAAAAE+NgEPrMyMEgwCD1hlFI2jkxJ0ehPLMkQ8ErMS8zOVXBNSc7M6+Y6/3+PVICXCwgdUCVYFqDESzCCBSRlALTGkxSYlwcQLn/QMAPVAdnK8lwSXEJJPhc2rlRw0G3ods/UnqB/1chJg5JIGbUkuOQEBLhYPASmH4r88mnYucbq8RWvT250oY/Y8XpVSfYtII5GIWEvAR2M+dLZK9xldxU0u6seOnrhiRrLhVzF0c3F0czN10TR2cTXRNDFwtdS0tTC10DE0tjc2MnCwMLIxMh4eT8XL3EgoKcVL1ck0TdxNKUzHwAzdJGOPgAAAA=";
const IMAGE_ATTACHMENT_TEXT_DATA: &str = "H4sIAAAAAAAAE23STWgTQRQH8GzSNJupNZNNmrabCENRWQIbQkybopd+2IBFDEoR6sWYZGvSxmzY7LZdP2oRoQehogeh4qGCFoWCH6AglHoRpQoitRRPPYgnlfZQetKiL9tn8NBllxl+M++/j2F4m/DDxduoTfzmEswBpaKzE6qukIF8ocLgPcf0qpXA2JCqMaOisLGCnmfpQraoGjm5ulKRK2Ypm2a6ykYVrTBkMj2vME01SjlZ1wplNqZqIxWWVTVNyepFM0JIj6KUWUZVy4RsvF4gIiV11S6gD2uUOEs4kA7RGiU7SoJyKA6UI7QBpU4ULEnS0I4wTnKiKdRZs3qr0gHpQdEaJRdmDdeyeKzLULslbqhzo+X+9QBG0DpxHw/WgHb4v3170Dpq/TdKHuuvdVSnBMxO3dJeS5zQGYcSQtFrQq0kJzVQgpDuRRtFE8EEtDG0VjAf2jhaC5gfzURrBmtCu4gWAAugXUJrAmtGu4zmB2tBu4LmA2tFm0ATwES0q2hesKDoJU6YT3LWcdppCA4gQHi4FH/g8cAFqc3bpjkiEnrgVOPgy+171+0Hj009plvdgp034CMkSGj6+PKrZ1KXPHkjNRicTW0JDv4aB4v7qoV3cm2f1+bNpffvfv1cWHSs1gph7e6o2+g64/N8XR3vebv0fA58Aj6uGvqkeGv8xf1+89PM90cfNn+vQOhkNdQdbuGJ4Odt/ZStrc/NzKYuTD/c2P4YcLvCAX5EEPrp081e282VVOT22fUHoanTzvBJntvNM4fI/kTf0c5oLBGX4/FoVI73RmNyZ6KvW062x2PJaHtHMhmNCQ1lI1MsZCPDZeV8/s38l+X6cGj3yJ3Vvzm/RsfwAwAA";

fn make_record(fields: Vec<(&str, Value, &str)>) -> CloudKitRecord {
    CloudKitRecord {
        record_name: "R1".into(),
        record_type: "Note".into(),
        record_change_tag: Some("1a".into()),
        fields: fields
            .into_iter()
            .map(|(k, value, t)| (k.to_string(), FieldValue { value, type_: t.into() }))
            .collect(),
        ..Default::default()
    }
}

fn encode_text_field(text: &str, runs: Vec<AttributeRun>) -> (&'static str, Value, &'static str) {
    let s = topotext::String {
        string: Some(text.into()),
        attribute_run: runs,
        ..Default::default()
    };
    let wrapper = versioned_document::Document {
        version: vec![versioned_document::Version {
            minimum_supported_version: Some(0),
            data: Some(s.encode().unwrap()),
            ..Default::default()
        }],
        ..Default::default()
    };
    let compressed = compress_note_document(&wrapper.encode().unwrap());
    (
        "TextDataEncrypted",
        json!(base64_encode(&compressed)),
        "ENCRYPTED_BYTES",
    )
}

fn styled(length: usize, style: u32) -> AttributeRun {
    AttributeRun {
        length: Some(length as u32),
        paragraph_style: Some(ParagraphStyle {
            style: Some(style),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn info(length: u32, id: Option<&str>, uti: &str) -> AttributeRun {
    AttributeRun {
        length: Some(length),
        attachment_info: Some(AttachmentInfo {
            attachment_identifier: id.map(Into::into),
            type_uti: Some(uti.into()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn classify(record: &CloudKitRecord, title_mode: TitleMode) -> NoteDecodeResult {
    classify_note_record(record, &ClassifyOptions { title_mode })
}

fn ok(result: NoteDecodeResult) -> DecodedNote {
    match result {
        NoteDecodeResult::Ok(decoded) => *decoded,
        other => panic!("expected ok, got {other:?}"),
    }
}

// --- classifications that never reach the Markdown gate -------------------

/// An attachment run that isn't on a lone placeholder can't be placed: its
/// placeholder is an unknown embed (written as its marker), and the note is
/// editable around it.
#[test]
fn an_attachment_info_run_not_on_a_lone_placeholder_is_an_unknown_embed() {
    let record = make_record(vec![encode_text_field(
        "Hi\n\u{fffc}",
        vec![AttributeRun::with_length(2), info(2, Some("A-1"), "public.jpeg")],
    )]);
    let decoded = ok(classify(&record, TitleMode::InBody));
    assert!(decoded.publishable, "{:?}", decoded.unpublishable_reason);
    assert_eq!(decoded.markdown_text, "Hi\n\u{fffc}");
    assert_eq!(
        decoded.embed_slots,
        vec![EmbedSlot::Unknown {
            type_uti: Some("public.jpeg".into())
        }]
    );
}

/// Runs past the end of the text say nothing of which characters they
/// mean: the note is the one kind still read-only, as its plain text.
#[test]
fn formatting_runs_overshooting_the_text_leave_the_note_read_only_as_plain_text() {
    let record = make_record(vec![encode_text_field("# Hi", vec![AttributeRun::with_length(9)])]);
    assert_eq!(
        classify(&record, TitleMode::InBody),
        NoteDecodeResult::Ok(Box::new(DecodedNote {
            title: String::new(),
            title_line: "# Hi".into(),
            body_text: "# Hi".into(),
            markdown_text: "# Hi".into(),
            format: None,
            title_stripped: false,
            embed_slots: vec![],
            attachments: vec![],
            table_markers: vec![],
            publishable: false,
            unpublishable_reason: Some(OVERSHOOTING_RUNS_REASON.into()),
        }))
    );
}

#[test]
fn a_note_missing_text_data_encrypted_is_unsyncable_with_the_missing_body_reason() {
    assert_eq!(
        classify(&make_record(vec![]), TitleMode::InBody),
        NoteDecodeResult::Unsyncable(UnsyncableReason::MissingBody)
    );
    // A non-string value is a missing body too.
    let record = make_record(vec![("TextDataEncrypted", Value::Null, "ENCRYPTED_BYTES")]);
    assert_eq!(
        classify(&record, TitleMode::InBody),
        NoteDecodeResult::Unsyncable(UnsyncableReason::MissingBody)
    );
    assert_eq!(UnsyncableReason::MissingBody.as_str(), "missing-body");
}

#[test]
fn a_note_whose_body_bytes_are_present_but_unparseable_is_undecodable() {
    let record = make_record(vec![(
        "TextDataEncrypted",
        json!(base64_encode(b"not a gzipped note document")),
        "ENCRYPTED_BYTES",
    )]);
    assert_eq!(
        classify(&record, TitleMode::InBody),
        NoteDecodeResult::Unsyncable(UnsyncableReason::Undecodable)
    );
    assert_eq!(UnsyncableReason::Undecodable.as_str(), "undecodable");
}

#[test]
fn a_note_explicitly_marked_deleted_is_deleted() {
    let record = make_record(vec![("Deleted", json!(1), "INT64")]);
    assert_eq!(classify(&record, TitleMode::InBody), NoteDecodeResult::Deleted);
    // Deleted: 0 is not.
    let live = make_record(vec![("Deleted", json!(0), "INT64")]);
    assert_eq!(
        classify(&live, TitleMode::InBody),
        NoteDecodeResult::Unsyncable(UnsyncableReason::MissingBody)
    );
}

#[test]
fn a_note_in_the_trash_folder_is_treated_as_deleted() {
    let record = make_record(vec![(
        "Folder",
        json!({"recordName": "TrashFolder-CloudKit"}),
        "REFERENCE",
    )]);
    assert_eq!(classify(&record, TitleMode::InBody), NoteDecodeResult::Deleted);
    let mut tombstone = make_record(vec![]);
    tombstone.deleted = Some(true);
    assert_eq!(classify(&tombstone, TitleMode::InBody), NoteDecodeResult::Deleted);
}

// --- cases through the Markdown round-trip gate ------------------------------

#[test]
fn a_plain_text_note_decodes_as_ok_with_no_attachments() {
    let record = make_record(vec![encode_text_field("Grocery list\nEggs\nMilk", vec![])]);
    let result = ok(classify(&record, TitleMode::InBody));
    assert_eq!(result.body_text, "Grocery list\nEggs\nMilk");
    assert_eq!(result.markdown_text, "Grocery list\nEggs\nMilk");
    assert!(result.embed_slots.is_empty());
    assert!(result.attachments.is_empty());
    assert!(result.publishable);
    assert_eq!(
        result.format.unwrap().iter().map(|p| p.kind).collect::<Vec<_>>(),
        vec![ParagraphKind::Body; 3]
    );
}

#[test]
fn a_real_audio_attachment_note_decodes_as_ok_surfacing_the_attachment_reference() {
    let record = make_record(vec![(
        "TextDataEncrypted",
        json!(AUDIO_ATTACHMENT_TEXT_DATA),
        "ENCRYPTED_BYTES",
    )]);
    let result = ok(classify(&record, TitleMode::InBody));
    assert!(result.body_text.contains("Call with Janice Elkins"));
    assert_eq!(
        result.attachments,
        vec![reference("7DAFDA6F-4AC4-41D8-9958-049373B80824", "com.apple.m4a-audio")]
    );
    assert!(result.publishable);
}

#[test]
fn a_real_image_attachment_note_decodes_as_ok_surfacing_the_attachment_reference() {
    let record = make_record(vec![
        (
            "TextDataEncrypted",
            json!(IMAGE_ATTACHMENT_TEXT_DATA),
            "ENCRYPTED_BYTES",
        ),
        ("FirstAttachmentThumbnail", json!({"fileChecksum": "x"}), "ASSETID"),
    ]);
    let result = ok(classify(&record, TitleMode::InBody));
    assert_eq!(
        result.attachments,
        vec![reference("7ED80274-4400-4C02-87EA-F542F056FF02", "public.jpeg")]
    );
    assert!(result.publishable);
}

#[test]
fn a_placeholder_with_no_matching_attachment_run_becomes_an_unknown_slot() {
    let record = make_record(vec![encode_text_field("Some note\n\u{fffc}", vec![])]);
    let result = ok(classify(&record, TitleMode::InBody));
    assert_eq!(result.body_text, "Some note\n\u{fffc}");
    assert_eq!(result.markdown_text, "Some note\n\u{fffc}");
    assert_eq!(result.embed_slots, vec![EmbedSlot::Unknown { type_uti: None }]);
    assert!(result.attachments.is_empty());
    assert!(result.publishable);
}

#[test]
fn a_partially_identified_attachment_run_yields_an_unknown_slot_carrying_its_uti() {
    let record = make_record(vec![encode_text_field(
        "Title\n\u{fffc}",
        vec![AttributeRun::with_length(6), info(1, None, "com.apple.drawing.2")],
    )]);
    let result = ok(classify(&record, TitleMode::InBody));
    assert_eq!(
        result.embed_slots,
        vec![EmbedSlot::Unknown {
            type_uti: Some("com.apple.drawing.2".into())
        }]
    );
    assert!(result.attachments.is_empty());
    assert!(result.publishable);
}

#[test]
fn a_note_with_trailing_spaces_stays_publishable_and_the_rendering_trims_them() {
    let record = make_record(vec![encode_text_field("Title \nFried Egg \nplain", vec![])]);
    let result = ok(classify(&record, TitleMode::InBody));
    assert!(result.publishable, "{:?}", result.unpublishable_reason);
    assert_eq!(result.body_text, "Title \nFried Egg \nplain");
    assert_eq!(result.markdown_text, "Title\nFried Egg\nplain");
}

fn titled(text: &str, runs: Vec<AttributeRun>) -> CloudKitRecord {
    make_record(vec![encode_text_field(text, runs)])
}

#[test]
fn filename_mode_leaves_the_title_paragraph_out_of_the_markdown() {
    let record = titled("My Note\n\nBody text", vec![styled(8, 0), styled(10, 3)]);
    let in_body = ok(classify(&record, TitleMode::InBody));
    let filename = ok(classify(&record, TitleMode::Filename));
    assert_eq!(in_body.markdown_text, "# My Note\n\nBody text");
    assert_eq!(filename.markdown_text, "\nBody text");
    assert!(filename.title_stripped);
    assert!(!in_body.title_stripped);
}

#[test]
fn the_whole_formatting_model_survives_stripping() {
    let record = titled("My Note\nBody text", vec![styled(8, 0), styled(9, 3)]);
    let result = ok(classify(&record, TitleMode::Filename));
    let format = result.format.unwrap();
    assert_eq!(format.len(), 2);
    assert_eq!(format[0].kind, ParagraphKind::Title);
    assert_eq!(format[0].text, "My Note");
}

#[test]
fn title_line_is_the_notes_real_first_line_not_apples_truncated_title() {
    let long = "A first line that runs well past the seventy-six characters Apple truncates its title metadata at";
    let mut record = titled(&format!("{long}\nBody"), vec![styled(len16(long) + 1, 0), styled(4, 3)]);
    record.fields.insert(
        "TitleEncrypted".into(),
        FieldValue {
            value: json!(base64_encode(slice16(long, 0, 76).as_bytes())),
            type_: "ENCRYPTED_BYTES".into(),
        },
    );
    let result = ok(classify(&record, TitleMode::Filename));
    assert_eq!(result.title_line, long);
    assert_ne!(result.title, result.title_line);
}

#[test]
fn a_monospaced_first_paragraph_strips_without_corrupting_the_fence() {
    let record = titled("code one\ncode two", vec![styled(9, 4), styled(8, 4)]);
    let result = ok(classify(&record, TitleMode::Filename));
    assert_eq!(
        result.markdown_text.matches("```").count() % 2,
        0,
        "{}",
        result.markdown_text
    );
}

#[test]
fn a_title_paragraph_holding_an_embed_placeholder_is_never_stripped() {
    let record = titled(
        "\u{fffc}\nBody text",
        vec![info(1, Some("A-1"), "public.jpeg"), styled(10, 3)],
    );
    let result = ok(classify(&record, TitleMode::Filename));
    assert!(!result.title_stripped);
    assert!(result.markdown_text.contains('\u{fffc}'));
}

#[test]
fn a_single_line_note_strips_to_an_empty_body() {
    let record = titled("Just a title", vec![styled(12, 0)]);
    let result = ok(classify(&record, TitleMode::Filename));
    assert_eq!(result.markdown_text, "");
    assert!(result.title_stripped);
    assert!(result.publishable);
}

#[test]
fn body_text_is_the_notes_raw_text_in_both_modes() {
    let record = titled("My Note\n\nBody text", vec![styled(8, 0), styled(10, 3)]);
    let in_body = ok(classify(&record, TitleMode::InBody));
    let filename = ok(classify(&record, TitleMode::Filename));
    assert_eq!(in_body.body_text, "My Note\n\nBody text");
    assert_eq!(filename.body_text, in_body.body_text);
}

/// Issue #21: a `\r` inside a code block or title reached the Markdown
/// gate's parser and panicked it; such notes now decode.
#[test]
fn carriage_returns_in_monospaced_and_title_paragraphs_decode() {
    let record = titled("x\ry\nbody", vec![styled(4, 4), styled(4, 3)]);
    let result = ok(classify(&record, TitleMode::InBody));
    assert!(result.publishable, "{:?}", result.unpublishable_reason);
    assert_eq!(result.markdown_text, "```\nx\ry\n```\nbody");

    let record = titled("h\rx\nbody", vec![styled(4, 0), styled(4, 3)]);
    let result = ok(classify(&record, TitleMode::InBody));
    assert!(result.publishable, "{:?}", result.unpublishable_reason);
    assert_eq!(result.markdown_text, "h\rx\n=\nbody");
}

/// A server-supplied nesting depth used to build one Markdown node per level
/// and overflow the stack; it is now read as the deepest the Markdown
/// writes, and the note is editable.
#[test]
fn an_absurd_block_quote_level_or_indent_is_read_as_the_deepest_nesting() {
    for (indent, block_quote_level, markdown) in [
        (0, 20_000, format!("{}- item", "> ".repeat(16))),
        // Under nothing, each level above it is an item holding only the
        // next one.
        (20_000, 0, format!("{}- item", "- ".repeat(16))),
    ] {
        let run = AttributeRun {
            length: Some(5),
            paragraph_style: Some(ParagraphStyle {
                style: Some(100),
                indent: Some(indent),
                block_quote_level: Some(block_quote_level),
                ..Default::default()
            }),
            ..Default::default()
        };
        let result = ok(classify(&titled("item\n", vec![run]), TitleMode::InBody));
        assert!(result.publishable);
        assert_eq!(result.markdown_text.split('\n').next(), Some(markdown.as_str()));
    }
}

/// A body past the size cap is undecodable without being decoded (the zlib
/// reader stops at its stream's end, so the padding alone would not stop it).
#[test]
fn an_oversize_body_is_undecodable() {
    let (key, value, type_) = encode_text_field("small note", vec![]);
    let mut padded = icloud_notes_sync::js::base64_decode(value.as_str().unwrap());
    padded.resize(padded.len() + (13 << 20), 0);
    let record = make_record(vec![(key, json!(base64_encode(&padded)), type_)]);
    assert_eq!(
        classify(&record, TitleMode::InBody),
        NoteDecodeResult::Unsyncable(UnsyncableReason::Undecodable)
    );
    let record = make_record(vec![(key, value, type_)]);
    assert!(ok(classify(&record, TitleMode::InBody)).publishable);
}

/// Every real fixture note classifies to its golden markdown (first
/// exported from icloud-md).
#[test]
fn real_fixture_notes_classify_to_their_golden_markdown() {
    for file in [
        "real_plain_note.json",
        "real_unicode_note.json",
        "real_first_save_note.json",
        "real_formatted_multi_edit_note.json",
    ] {
        let path = format!("{}/tests/fixtures/real/{file}", env!("CARGO_MANIFEST_DIR"));
        let json: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let record = make_record(vec![("TextDataEncrypted", json["base64"].clone(), "ENCRYPTED_BYTES")]);
        let result = ok(classify(&record, TitleMode::InBody));
        assert_eq!(
            result.markdown_text,
            json["golden"]["markdown"].as_str().unwrap(),
            "{file}"
        );
    }
}

// --- what a note's file can't hold (found by `roundtrip_property`) --------

const TABLE: &str = "com.apple.notes.table";

/// A table is written in its placeholder's place: text after it on the line
/// would end its last row early, a line after it that looks like a row
/// would become one, and text before it, or a list, heading, quote or code
/// block around it, keeps it from being found where it is written at all.
/// The file would read back as another note (and push refuse every edit):
/// such a table is written as its embed marker, which stays where it is.
#[test]
fn a_table_the_markdown_cant_keep_apart_from_its_neighbours_is_written_as_its_marker() {
    for (text, runs) in [
        ("\u{fffc}#", vec![info(1, Some("T1"), TABLE), styled(1, 3)]),
        ("\u{fffc}\n|x|", vec![info(1, Some("T1"), TABLE), styled(4, 3)]),
        // Not on a plain line of its own: never found where it is written.
        ("x\u{fffc}", vec![styled(1, 3), info(1, Some("T1"), TABLE)]),
        ("\u{fffc}", vec![styled_info(TABLE, 100)]),
        ("\u{fffc}", vec![styled_info(TABLE, 1)]),
        ("\u{fffc}", vec![styled_info(TABLE, 4)]),
        ("\u{fffc}", vec![quoted_info(TABLE)]),
    ] {
        let result = ok(classify(&titled(text, runs), TitleMode::InBody));
        assert!(result.publishable, "{text:?}");
        assert_eq!(result.table_markers, vec![0], "{text:?}");
    }
    for (text, runs) in [
        (
            "Title\n\u{fffc}\nafter",
            vec![styled(6, 0), info(1, Some("T1"), TABLE), styled(6, 3)],
        ),
        ("\u{fffc}\n| not a row", vec![info(1, Some("T1"), TABLE), styled(12, 3)]),
        (
            "x\u{fffc}#",
            vec![styled(1, 3), info(1, Some("A1"), "public.png"), styled(1, 3)],
        ),
    ] {
        let result = ok(classify(&titled(text, runs), TitleMode::InBody));
        assert!(result.publishable && result.table_markers.is_empty(), "{text:?}");
    }
}

/// A placeholder run carrying `uti` and the paragraph style `style`.
fn styled_info(uti: &str, style: u32) -> AttributeRun {
    AttributeRun {
        paragraph_style: Some(ParagraphStyle {
            style: Some(style),
            ..Default::default()
        }),
        ..info(1, Some("T1"), uti)
    }
}

/// A placeholder run carrying `uti`, in a quote.
fn quoted_info(uti: &str) -> AttributeRun {
    AttributeRun {
        paragraph_style: Some(ParagraphStyle {
            block_quote_level: Some(1),
            ..Default::default()
        }),
        ..info(1, Some("T1"), uti)
    }
}

/// What a note's file can't hold is put back when push reads it: the empty
/// lines an in-body note starts with (the frontmatter takes the blank lines
/// after it), and nothing at all for a filename-as-title note that is only
/// its title (its empty file reads as one empty line). Found by
/// `roundtrip_property`: an edit dropped the first, and a push of the second
/// added an empty line to the note.
#[test]
fn the_lines_a_note_file_cant_hold_are_put_back() {
    use icloud_notes_sync::md::parse::parse_note_markdown;
    for (text, file_body, wanted) in [
        ("\nHello", "Hello more", "\nHello more"),
        ("\n\nHello", "Hello", "\n\nHello"),
        ("\n\n", "", "\n\n"),
        ("Hello", "Hello", "Hello"),
        ("\nHello", "\u{20}\nHello", "\nHello"),
    ] {
        let note = ok(classify(&titled(text, vec![]), TitleMode::InBody));
        let read = note.with_unwritten_lines(parse_note_markdown(file_body).unwrap());
        assert_eq!(read.text, wanted, "{text:?}");
    }
    let note = ok(classify(
        &titled("Just a title", vec![styled(12, 0)]),
        TitleMode::Filename,
    ));
    assert!(
        note.with_unwritten_lines(parse_note_markdown("").unwrap())
            .paragraphs
            .is_empty()
    );
    let note = ok(classify(&titled("Title\n", vec![styled(6, 0)]), TitleMode::Filename));
    assert_eq!(
        note.with_unwritten_lines(parse_note_markdown("").unwrap())
            .paragraphs
            .len(),
        1
    );
}
