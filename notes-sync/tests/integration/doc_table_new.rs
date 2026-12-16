//! A new table's document, against Apple's own first saves.

use icloud_notes_sync::doc::table_edit::{apply_table_edit_with, validate_table_document_invariants};
use icloud_notes_sync::doc::table_new::{new_table_document, new_table_document_with};
use icloud_notes_sync::doc::tables::{
    TableDocument, encode_table_document, grid_from_table_document, parse_table_document,
};
use icloud_notes_sync::doc::text::decompress_note_document;
use icloud_notes_sync::js::base64_decode;

use crate::common;

const REPLICA: [u8; 16] = [7; 16];

/// Apple's document built again from its grid and its identities.
fn assert_rebuilt_as_apple_saved_it(base64: &str) {
    let apple = base64_decode(base64);
    let saved = parse_table_document(&apple).unwrap();
    let mut uuids = saved.uuid_table().iter().map(|u| <[u8; 16]>::try_from(&u[..]).unwrap());
    let replica = uuids.next().unwrap();
    let grid = grid_from_table_document(&saved).unwrap();
    let built = new_table_document_with(&grid, &replica, &mut || uuids.next().unwrap()).unwrap();
    assert_eq!(uuids.next(), None);

    let mut built = parse_table_document(&built).unwrap();
    // Apple's client lists the names of its two table types once more for
    // each table it has seen.
    let (names, again) = saved.document.type_item.split_at(5);
    assert_eq!(built.document.type_item, names);
    assert!(again.chunks(2).all(|pair| pair == &names[3..]));
    built.document.type_item = saved.document.type_item.clone();
    assert_eq!(
        decompress_note_document(&encode_table_document(&built).unwrap()).unwrap(),
        decompress_note_document(&apple).unwrap()
    );
}

#[test]
fn a_new_table_is_byte_for_byte_as_apple_saves_one() {
    assert_rebuilt_as_apple_saved_it(common::fixture("table_first_revision.json")["base64"].as_str().unwrap());
    let empty = &common::fixture("table_evolution_revisions.json")["revisions"][0];
    assert_rebuilt_as_apple_saved_it(empty["base64"].as_str().unwrap());
}

fn built(grid: &[Vec<String>]) -> TableDocument {
    parse_table_document(&new_table_document(grid, &REPLICA).unwrap()).unwrap()
}

#[test]
fn a_new_table_holds_any_text_and_can_be_edited_like_any_other() {
    let grid = common::strings(&[
        &["Name", "Ωmega 🧪", ""],
        &["two\nlines", "some spaces", "| pipe"],
        &["", "", "last"],
    ]);
    let table = built(&grid);
    assert_eq!(grid_from_table_document(&table).unwrap(), grid);

    // By the replica that made it, and by another.
    for replica in [REPLICA, [9; 16]] {
        let mut table = table.clone();
        let edits: [&[&[&str]]; 3] = [
            &[
                &["Name", "Ωmega", ""],
                &["two\nlines", "some spaces", "| pipe"],
                &["", "", "last"],
            ],
            &[
                &["Name", "Ωmega", ""],
                &["two\nlines", "some spaces", "| pipe"],
                &["new", "row", ""],
                &["", "", "last"],
            ],
            &[&["Name", ""], &["two\nlines", "| pipe"], &["new", ""], &["", "last"]],
        ];
        let mut random = common::counting_uuids();
        for edit in edits {
            let edited = common::strings(edit);
            assert!(apply_table_edit_with(&mut table, &edited, &replica, &mut random).unwrap());
            validate_table_document_invariants(&table).unwrap();
            assert_eq!(grid_from_table_document(&table).unwrap(), edited);
        }
    }
}

#[test]
fn the_smallest_table_and_a_large_one() {
    for (rows, columns) in [(1, 1), (1, 7), (60, 12)] {
        let grid: Vec<Vec<String>> = (0..rows)
            .map(|row| (0..columns).map(|column| format!("r{row} c{column}")).collect())
            .collect();
        assert_eq!(grid_from_table_document(&built(&grid)).unwrap(), grid);
    }
}

#[test]
fn two_new_tables_share_no_identity() {
    let grid = common::strings(&[&["A", "B"]]);
    let (one, other) = (built(&grid), built(&grid));
    assert_eq!(one.uuid_table()[0], other.uuid_table()[0]);
    assert!(
        one.uuid_table()[1..]
            .iter()
            .all(|uuid| !other.uuid_table().contains(uuid))
    );
}

#[test]
fn a_grid_that_is_no_table_is_refused() {
    for grid in [vec![], vec![vec![]], common::strings(&[&["A", "B"], &["1"]])] {
        assert!(new_table_document(&grid, &REPLICA).is_err(), "{grid:?}");
    }
}
