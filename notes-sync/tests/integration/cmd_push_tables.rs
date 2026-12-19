//! Adding a table to a note from here: a Markdown table that is none of the
//! note's becomes an `Attachment` of its own, created with the note's edit
//! in one atomic request.

use std::path::Path;
use std::sync::Arc;

use icloud_notes_sync::cmd::NoProgress;
use icloud_notes_sync::cmd::clone::{CloneOptions, run_clone_with};
use icloud_notes_sync::cmd::plan::PlanResolution;
use icloud_notes_sync::doc::embeds::{EmbedSlot, TABLE_UTI};
use icloud_notes_sync::doc::tables::{grid_from_table_document, parse_table_document};
use icloud_notes_sync::js::base64_decode;
use serde_json::{Value, json};

use crate::cmd_push_attach::{
    NOTE, NOTE_FILE, Server, append, attach, cloned_vault, is_uppercase_uuid, png, preview, push, reference, refusal,
    serve, state,
};
use crate::common;

const TABLE: &str = "| Day | Plan |\n| - | - |\n| Mon | Swim |\n";
const O: &str = "\u{fffc}";

fn grid_of(record: &Value) -> Vec<Vec<String>> {
    let document = base64_decode(record["fields"]["MergeableDataEncrypted"]["value"].as_str().unwrap());
    grid_from_table_document(&parse_table_document(&document).unwrap()).unwrap()
}

/// The note's text in iCloud, and the grid of each of its tables, in order.
fn note(server: &Server, name: &str) -> (String, Vec<Vec<Vec<String>>>) {
    let (text, slots) = server.note_text(name);
    let tables = slots
        .iter()
        .filter_map(|slot| match slot {
            EmbedSlot::Attachment(a) if a.type_uti == TABLE_UTI => {
                Some(grid_of(&server.record(&a.attachment_identifier).unwrap()))
            }
            _ => None,
        })
        .collect();
    (text, tables)
}

/// A file's text without the ID block.
fn body(vault: &Path, file: &str) -> String {
    let text = common::read(vault, file);
    match text.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---\n")) {
        Some((_, body)) => body.trim_start_matches('\n').to_owned(),
        None => text,
    }
}

/// The note `name` as another computer gets it.
fn elsewhere(server: &Arc<Server>, name: &str) -> String {
    let dir = icloud_session::temp::tempdir().unwrap();
    let vault = dir.path().join("vault");
    run_clone_with(&serve(server), &vault, &mut NoProgress, &CloneOptions::default()).unwrap();
    body(&vault, &state(&vault).notes[name].file)
}

/// The record name of the note in `file`.
fn record_of(vault: &Path, file: &str) -> String {
    let notes = state(vault).notes;
    notes.into_iter().find(|(_, entry)| entry.file == file).unwrap().0
}

/// Pushes, and answers what it says it did of each note.
fn pushed(server: &Arc<Server>, vault: &Path) -> Vec<String> {
    let result = push(server, vault);
    result
        .entries
        .iter()
        .map(|e| match &e.outcome {
            Some(outcome) => outcome.message.clone(),
            None => panic!("{:?}", e.entry),
        })
        .collect()
}

fn set_up() -> (icloud_session::temp::TempDir, std::path::PathBuf, Arc<Server>) {
    let dir = icloud_session::temp::tempdir().unwrap();
    let vault = cloned_vault(dir.path());
    (dir, vault, Arc::new(Server::with_note()))
}

#[test]
fn a_table_written_into_a_note_is_created_with_the_edit_in_one_atomic_request() {
    let (_dir, vault, server) = set_up();
    append(&vault, NOTE_FILE, &format!("\nThe week:\n\n{TABLE}\nThat is all.\n"));
    let planned = preview(&server, &vault);
    assert_eq!(planned.entries[0].entry.resolution, PlanResolution::Ready);
    assert_eq!(planned.entries[0].entry.remark.as_deref(), Some("adds a table"));
    assert!(server.posts_to("/records/modify").is_empty());

    assert_eq!(pushed(&server, &vault), ["Pushed Test Note.md, with its new table"]);
    let requests = server.posts_to("/records/modify");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["atomic"], true);
    let operations = requests[0]["operations"].as_array().unwrap();
    assert_eq!(operations.len(), 2);
    assert_eq!(operations[0]["operationType"], "update");
    assert_eq!(operations[0]["record"]["recordName"], NOTE);
    assert_eq!(operations[1]["operationType"], "create");
    let created = &operations[1]["record"];
    let name = created["recordName"].as_str().unwrap();
    assert!(is_uppercase_uuid(name), "{name}");
    assert_eq!(created["recordType"], "Attachment");
    assert_eq!(created["parent"]["recordName"], NOTE);
    assert_eq!(created["fields"]["UTI"]["value"], TABLE_UTI);
    assert_eq!(created["fields"]["Note"]["value"], reference(NOTE));

    let (text, tables) = note(&server, NOTE);
    assert!(text.contains(&format!("The week:\n\n{O}\n\nThat is all.")), "{text:?}");
    assert_eq!(tables, [common::strings(&[&["Day", "Plan"], &["Mon", "Swim"]])]);
    assert_eq!(state(&vault).table_attachments.unwrap()[name].note_record_name, NOTE);

    // It is the note's own from here on: nothing more to send, an edit of it
    // edits it, and another computer gets the same text.
    assert_eq!(pushed(&server, &vault), Vec::<String>::new());
    let path = vault.join(NOTE_FILE);
    let text = std::fs::read_to_string(&path).unwrap().replace("Swim", "Run");
    std::fs::write(&path, text).unwrap();
    assert_eq!(pushed(&server, &vault), ["Pushed Test Note.md"]);
    assert_eq!(
        note(&server, NOTE).1,
        [common::strings(&[&["Day", "Plan"], &["Mon", "Run"]])]
    );
    assert_eq!(elsewhere(&server, NOTE), body(&vault, NOTE_FILE));
}

#[test]
fn a_new_note_takes_its_tables_and_files_with_it() {
    let (_dir, vault, server) = set_up();
    attach(&vault, "pic.png", &png(4, 3));
    let text = format!("Trip\n\n{TABLE}\n![pic.png](attachments/pic.png)\n\n| A |\n| - |\n| b |\n\nEnd\n");
    common::write_vault_file(&vault, "Trip.md", &text);
    assert_eq!(
        pushed(&server, &vault),
        ["Created Trip.md, with its attachment and 2 tables"]
    );
    let requests = server.posts_to("/records/modify");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["operations"].as_array().unwrap().len(), 5);
    let name = requests[0]["operations"][0]["record"]["recordName"].as_str().unwrap();
    let (text, tables) = note(&server, name);
    assert_eq!(text.trim_end(), format!("Trip\n\n{O}\n\n{O}\n\n{O}\n\nEnd"));
    assert_eq!(
        tables,
        [
            common::strings(&[&["Day", "Plan"], &["Mon", "Swim"]]),
            common::strings(&[&["A"], &["b"]])
        ]
    );
    assert_eq!(state(&vault).table_attachments.unwrap().len(), 2);
    assert_eq!(pushed(&server, &vault), Vec::<String>::new());
    assert_eq!(elsewhere(&server, name), body(&vault, "Trip.md"));
}

/// The table of the note stays its own, and is edited, wherever the new ones
/// are written.
#[test]
fn a_table_added_beside_another_leaves_that_one_itself() {
    let new = "| X | Y |\n| - | - |\n| 1 | 2 |\n";
    for (above, below) in [(true, false), (false, true), (true, true)] {
        let (_dir, vault, server) = set_up();
        append(&vault, NOTE_FILE, &format!("\n{TABLE}\n"));
        pushed(&server, &vault);
        let own = state(&vault).table_attachments.unwrap().keys().next().unwrap().clone();

        let edited = TABLE.replace("Swim", "Run");
        let mut around = edited.clone();
        if above {
            around = format!("{new}\n{around}");
        }
        if below {
            around = format!("{around}\n{new}");
        }
        let path = vault.join(NOTE_FILE);
        let text = std::fs::read_to_string(&path).unwrap().replace(TABLE, &around);
        std::fs::write(&path, text).unwrap();
        assert_eq!(pushed(&server, &vault).len(), 1);

        let edited = common::strings(&[&["Day", "Plan"], &["Mon", "Run"]]);
        assert_eq!(grid_of(&server.record(&own).unwrap()), edited);
        let new = common::strings(&[&["X", "Y"], &["1", "2"]]);
        let mut expected = vec![edited];
        if above {
            expected.insert(0, new.clone());
        }
        if below {
            expected.push(new);
        }
        assert_eq!(note(&server, NOTE).1, expected);
        assert_eq!(elsewhere(&server, NOTE), body(&vault, NOTE_FILE));
    }
}

/// A cell is plain text in iCloud: what is written as formatting here shows
/// as it was typed, and is text to every computer.
#[test]
fn formatting_in_a_cell_is_text() {
    let (_dir, vault, server) = set_up();
    common::write_vault_file(&vault, "Made.md", "Made\n\n| A |\n| - |\n| **b** `c` |\n");
    assert_eq!(push(&server, &vault).failures(), Vec::<&str>::new());
    let name = record_of(&vault, "Made.md");
    assert_eq!(note(&server, &name).1, [common::strings(&[&["A"], &["**b** `c`"]])]);
    assert!(elsewhere(&server, &name).contains(r"\*\*b\*\*"));
    assert_eq!(pushed(&server, &vault), Vec::<String>::new());
}

/// Wherever it is in the text, another computer gets the text as it is here.
#[test]
fn a_table_reads_the_same_everywhere() {
    for text in [
        TABLE.to_owned(),
        format!("Title\n{TABLE}"),
        format!("Title\n{TABLE}right below\n"),
        format!("Title\n\n{TABLE}\n\n{TABLE}\nend\n"),
        format!("Title\n\n- a list\n- of two\n\n{TABLE}\n> quoted\n\n{TABLE}"),
        "Title\n\n| one<br>two | \\| |\n| - | - |\n| | café 🧪 |\n".to_owned(),
        format!("Title\n\n- a list\n{TABLE}> quoted\n{TABLE}\nend\n"),
    ] {
        let (_dir, vault, server) = set_up();
        common::write_vault_file(&vault, "Made.md", &text);
        let result = push(&server, &vault);
        assert_eq!(result.failures(), Vec::<&str>::new(), "{text:?}");
        let there = elsewhere(&server, &record_of(&vault, "Made.md"));
        // A table right below a list item or a quote reads a blank line below.
        let text = text
            .replace(&format!("- a list\n{TABLE}"), &format!("- a list\n\n{TABLE}"))
            .replace(&format!("> quoted\n{TABLE}"), &format!("> quoted\n\n{TABLE}"));
        assert_eq!(there.trim_end(), text.trim_end());
    }
}

#[test]
fn a_run_cut_off_after_icloud_took_a_table_does_not_create_it_again() {
    for (file, records) in [(NOTE_FILE, 2), ("New.md", 3)] {
        let (_dir, vault, server) = set_up();
        if file == NOTE_FILE {
            append(&vault, file, &format!("\n{TABLE}"));
        } else {
            common::write_vault_file(&vault, file, &format!("New\n\n{TABLE}"));
        }
        *server.die_after_modify.lock().unwrap() = true;
        let killed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| push(&server, &vault)));
        assert!(killed.is_err());
        assert_eq!(server.records.lock().unwrap().len(), records);
        assert!(state(&vault).table_attachments.unwrap_or_default().is_empty());

        assert_eq!(push(&server, &vault).failures(), Vec::<&str>::new());
        assert_eq!(server.records.lock().unwrap().len(), records, "{file}");
        assert_eq!(state(&vault).table_attachments.unwrap().len(), 1, "{file}");
        assert_eq!(pushed(&server, &vault), Vec::<String>::new());
    }
}

#[test]
fn a_table_icloud_refuses_leaves_the_note_as_it_was() {
    let (_dir, vault, _) = set_up();
    let mut server = Server::with_note();
    server.reject = Some(("Attachment", "BAD_REQUEST"));
    let server = Arc::new(server);
    append(&vault, NOTE_FILE, &format!("\n{TABLE}"));
    let result = push(&server, &vault);
    assert_eq!(result.failures().len(), 1);
    assert_eq!(server.records.lock().unwrap().len(), 1);
    assert!(state(&vault).table_attachments.unwrap_or_default().is_empty());
    assert!(body(&vault, NOTE_FILE).contains(TABLE));
}

/// The checker's word on a new table is the push's.
#[test]
fn a_table_that_would_not_stay_one_is_refused_with_its_line() {
    for (text, reason) in [
        ("Title\n\n| A | B |\n| - | - |\n| 1 |\n", "line 5 (\"| 1 |\"): this row"),
        (
            "Title\n\n| A | B |\n| - | - |\n---\n",
            "line 3 (\"| A | B |\"): nothing separates",
        ),
    ] {
        let (_dir, vault, server) = set_up();
        common::write_vault_file(&vault, "Made.md", text);
        let result = push(&server, &vault);
        assert!(refusal(&result).starts_with(reason), "{result:?}");
        assert!(server.posts_to("/records/modify").is_empty());
        append(
            &vault,
            NOTE_FILE,
            &format!("\n{}", text.trim_start_matches("Title\n\n")),
        );
        let result = push(&server, &vault);
        assert_eq!(server.posts_to("/records/modify").len(), 0, "{result:?}");
    }
}

#[test]
fn a_table_taken_out_is_refused() {
    let (_dir, vault, server) = set_up();
    append(&vault, NOTE_FILE, &format!("\n{TABLE}"));
    pushed(&server, &vault);
    let path = vault.join(NOTE_FILE);
    let text = std::fs::read_to_string(&path).unwrap().replace(TABLE, "");
    std::fs::write(&path, text).unwrap();
    let reason = refusal(&push(&server, &vault)).to_owned();
    assert!(reason.contains("a table was taken out of the note"), "{reason}");
    assert_eq!(note(&server, NOTE).1.len(), 1);
    let _ = json!(null);
}
