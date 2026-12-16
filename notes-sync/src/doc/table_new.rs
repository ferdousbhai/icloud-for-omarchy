//! A new table's document, laid out as Apple's own first save of one
//! (measured on two: `table_first_revision.json`, and revision 0 of
//! `table_evolution_revisions.json`, under `tests/fixtures/real/`). Given
//! their identities it comes out the same byte for byte, but for the type
//! names, of which Apple's web client lists the last two over and over.

use super::Result;
use super::embeds::OBJECT_REPLACEMENT_CHARACTER;
use super::proto::crdt::document::custom_object::MapEntry;
use super::proto::crdt::document::{CustomObject, DocObject};
use super::proto::crdt::string_array::ArrayAttachment;
use super::proto::crdt::vector_timestamp::Element;
use super::proto::crdt::{
    self, Array, Dictionary, ObjectID, OrderedSet, RegisterLatest, StringArray, Timestamp, VectorTimestamp,
};
use super::proto::topotext::vector_timestamp::{Clock, clock::ReplicaClock};
use super::proto::topotext::{self, AttributeRun};
use super::proto::{Message, versioned_document};
use super::table_edit::{
    RandomSource, TopotextClockSource, apply_cell_text_edit, encode_cell_document, new_cell_document,
    random_uuid_bytes, ref_to, stamped_element, validate_table_document_invariants,
};
use super::tables::{
    LEFT_TO_RIGHT_DIRECTION, fail, grid_from_table_document, parse_table_document, table_document_round_trips,
};
use super::text::{VersionedDocument, compress_note_document, encode_versioned_document};

/// The names objects refer to by index.
const KEYS: [&str; 7] = [
    "identity",
    "crTableColumnDirection",
    "self",
    "crRows",
    "UUIDIndex",
    "crColumns",
    "cellColumns",
];
const IDENTITY: i32 = 0;
const COLUMN_DIRECTION: i32 = 1;
const SELF: i32 = 2;
const ROWS: i32 = 3;
const UUID_INDEX: i32 = 4;
const COLUMNS: i32 = 5;
const CELL_COLUMNS: i32 = 6;

const TYPES: [&str; 5] = [
    "com.apple.CRDT.NSNumber",
    "com.apple.CRDT.NSString",
    "com.apple.CRDT.NSUUID",
    "com.apple.notes.CRTable",
    "com.apple.notes.ICTable",
];
const STRING: i32 = 1;
const UUID: i32 = 2;
const TABLE: i32 = 4;

/// The one save there is, by the one replica: what each element is stamped
/// with.
const STAMP: (u64, u64) = (0, 1);

/// The document of a new table holding `grid`, compressed as an
/// `Attachment` record's `MergeableDataEncrypted` is.
pub fn new_table_document(grid: &[Vec<String>], replica: &[u8; 16]) -> Result<Vec<u8>> {
    new_table_document_with(grid, replica, &mut random_uuid_bytes)
}

/// [`new_table_document`] with an injectable random source: the content,
/// then the ordering identity of each row, the last one first, and then of
/// each column.
pub fn new_table_document_with(grid: &[Vec<String>], replica: &[u8; 16], random: RandomSource) -> Result<Vec<u8>> {
    let columns = grid.first().map_or(0, Vec::len);
    if columns == 0 || grid.iter().any(|row| row.len() != columns) {
        return fail("A new table needs a row, a column, and the same number of cells in every row");
    }
    let mut table = NewTable {
        document: crdt::Document {
            version: Some(stamp()),
            key_item: KEYS.map(String::from).to_vec(),
            type_item: TYPES.map(String::from).to_vec(),
            uuid_item: vec![replica.to_vec()],
            ..Default::default()
        },
        clock: FirstSave { units: 0 },
        random,
    };
    table.build(grid)?;
    let NewTable {
        mut document, clock, ..
    } = table;
    document.tt_timestamp = Some(topotext::VectorTimestamp {
        clock: vec![Clock {
            replica_uuid: Some(replica.to_vec()),
            replica_clock: [clock.units, 1]
                .map(|clock| ReplicaClock {
                    clock: Some(clock),
                    ..Default::default()
                })
                .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let wrapper = VersionedDocument {
        wrapper: versioned_document::Document {
            serialization_version: Some(0),
            version: vec![versioned_document::Version {
                serialization_version: Some(0),
                minimum_supported_version: Some(0),
                ..Default::default()
            }],
            ..Default::default()
        },
    };
    let compressed = compress_note_document(&encode_versioned_document(&wrapper, &document.encode()?)?);

    let written = parse_table_document(&compressed)?;
    validate_table_document_invariants(&written)?;
    if grid_from_table_document(&written)? != grid || !table_document_round_trips(&compressed) {
        return fail("the new table doesn't read back as it was written - refusing to send it");
    }
    Ok(compressed)
}

fn stamp() -> VectorTimestamp {
    VectorTimestamp {
        element: vec![Element {
            replica_index: Some(STAMP.0),
            clock: Some(STAMP.1),
            subclock: Some(0),
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// The clock of a first save: the text of every string starts at 0, and the
/// document's clock ends past the longest.
struct FirstSave {
    units: u32,
}

impl TopotextClockSource for FirstSave {
    fn replica_index(&self) -> u32 {
        1
    }

    fn take(&mut self, units: u32) -> u32 {
        self.units = self.units.max(units);
        0
    }

    fn take_tombstone_anchor(&mut self, _: u32) -> Result<u32> {
        fail("A new table has no text to delete")
    }
}

struct NewTable<'a> {
    document: crdt::Document,
    clock: FirstSave,
    random: RandomSource<'a>,
}

impl NewTable<'_> {
    fn build(&mut self, grid: &[Vec<String>]) -> Result<()> {
        let table = self.reserve();
        let direction = self.reserve();
        let left_to_right = self.push_custom(
            STRING,
            vec![(
                SELF,
                ObjectID {
                    string_value: Some(LEFT_TO_RIGHT_DIRECTION.into()),
                    ..Default::default()
                },
            )],
        );
        self.document.object[direction as usize].register_latest = Some(RegisterLatest {
            timestamp: Some(Timestamp {
                replica_index: Some(STAMP.0),
                counter: Some(STAMP.1 as i64),
                ..Default::default()
            }),
            contents: Some(ref_to(left_to_right)),
            ..Default::default()
        });
        let (rows_ref, rows) = self.push_ordered_set(grid.len())?;
        let (columns_ref, columns) = self.push_ordered_set(grid[0].len())?;
        let cells_ref = self.push_cells(grid, &rows, &columns)?;
        self.document.object[table as usize] = custom(
            TABLE,
            vec![
                (
                    IDENTITY,
                    ObjectID {
                        string_value: Some("0".repeat(32)),
                        ..Default::default()
                    },
                ),
                (COLUMN_DIRECTION, ref_to(direction)),
                (ROWS, ref_to(rows_ref)),
                (COLUMNS, ref_to(columns_ref)),
                (CELL_COLUMNS, ref_to(cells_ref)),
            ],
        );
        Ok(())
    }

    fn push(&mut self, object: DocObject) -> u32 {
        self.document.object.push(object);
        self.document.object.len() as u32 - 1
    }

    /// An object's place, taken before those it refers to are there.
    fn reserve(&mut self) -> u32 {
        self.push(DocObject::default())
    }

    fn push_custom(&mut self, type_: i32, entries: Vec<(i32, ObjectID)>) -> u32 {
        self.push(custom(type_, entries))
    }

    /// A fresh identity: its object and its UUID.
    fn push_identity(&mut self) -> (u32, Vec<u8>) {
        let uuid = (self.random)().to_vec();
        self.document.uuid_item.push(uuid.clone());
        let index = ObjectID {
            unsigned_integer_value: Some(self.document.uuid_item.len() as u64 - 1),
            ..Default::default()
        };
        (self.push_custom(UUID, vec![(UUID_INDEX, index)]), uuid)
    }

    /// The order of `count` rows or columns, and the content identity of
    /// each, by position.
    fn push_ordered_set(&mut self, count: usize) -> Result<(u32, Vec<u32>)> {
        let set_ref = self.reserve();
        let mut content_refs = Vec::with_capacity(count);
        let mut attachments = Vec::with_capacity(count);
        let mut contents = Dictionary::default();
        let mut set = Dictionary::default();
        for position in (0..count).rev() {
            let (content_ref, _) = self.push_identity();
            let (ordering_ref, ordering_uuid) = self.push_identity();
            contents.element.push(stamped_element(ordering_ref, content_ref, STAMP));
            set.element.push(stamped_element(ordering_ref, ordering_ref, STAMP));
            content_refs.push(content_ref);
            attachments.push(ArrayAttachment {
                attachment_index: Some(position as u64),
                contents: Some(ordering_uuid),
                ..Default::default()
            });
        }
        content_refs.reverse();
        attachments.reverse();
        let mut mirror = self.string(&String::from(OBJECT_REPLACEMENT_CHARACTER).repeat(count))?;
        mirror.attribute_run = vec![AttributeRun::with_length(1); count];
        self.document.object[set_ref as usize].ts_ordered_set = Some(OrderedSet {
            array: Some(Array {
                array: Some(StringArray {
                    contents: Some(mirror),
                    attachments,
                    ..Default::default()
                }),
                dictionary: Some(contents),
                ..Default::default()
            }),
            set: Some(set),
            ..Default::default()
        });
        Ok((set_ref, content_refs))
    }

    /// Each column's cells, by row.
    fn push_cells(&mut self, grid: &[Vec<String>], rows: &[u32], columns: &[u32]) -> Result<u32> {
        let cells_ref = self.reserve();
        let mut by_column = Dictionary::default();
        for (column, &column_ref) in columns.iter().enumerate() {
            let column_cells_ref = self.reserve();
            let mut by_row = Dictionary::default();
            for (row, &row_ref) in grid.iter().zip(rows) {
                let string = Some(self.string(&row[column])?);
                let cell_ref = self.push(DocObject {
                    string,
                    ..Default::default()
                });
                by_row.element.push(stamped_element(row_ref, cell_ref, STAMP));
            }
            self.document.object[column_cells_ref as usize].dictionary = Some(by_row);
            by_column
                .element
                .push(stamped_element(column_ref, column_cells_ref, STAMP));
        }
        self.document.object[cells_ref as usize].dictionary = Some(by_column);
        Ok(cells_ref)
    }

    fn string(&mut self, text: &str) -> Result<topotext::String> {
        let mut string = new_cell_document();
        apply_cell_text_edit(&mut string, text, &mut self.clock)?;
        Ok(encode_cell_document(&string))
    }
}

fn custom(type_: i32, entries: Vec<(i32, ObjectID)>) -> DocObject {
    DocObject {
        custom: Some(CustomObject {
            type_: Some(type_),
            map_entry: entries
                .into_iter()
                .map(|(key, value)| MapEntry {
                    key: Some(key),
                    value: Some(value),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }),
        ..Default::default()
    }
}
