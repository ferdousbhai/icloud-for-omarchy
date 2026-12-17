//! Once per vault: the notes versions up to 0.21 left in iCloud with their
//! replica table out of order (DESIGN.md, "Replica order") are sent again as
//! every device can merge them, text and formatting unchanged. Until then an
//! iPhone, iPad or Mac can stop syncing Notes at any of them, with nothing to
//! show for it here, so this does not wait for an edit or a commit.

use std::path::Path;

use indexmap::IndexMap;
use serde_json::{Value, json};

use super::errors::Error;
use super::push::{follow_change_tag, own_replica};
use super::remote::{Connector, resolve_folder_account};
use crate::cloudkit::{CloudKitRecord, RecordUpdate, RecordUpdateResult, UpdateFieldValue, UpdateFields, note_zone};
use crate::doc::document::{
    NoteDocument, encode_note_document, note_document_round_trips, parse_note_document, repair_replica_order,
    replicas_in_order,
};
use crate::doc::text::{compress_note_document, decompress_note_document};
use crate::js;
use crate::vault::migrate::read_vault;
use crate::vault::state::write_clone_state;

/// state.json: the notes still to look at. Absent until the first run, which
/// looks at every note; empty from then on, but for notes iCloud gave no
/// answer for or that changed there meanwhile.
const LEFT_KEY: &str = "replicaOrderLeft";

/// Sends what is out of order; how many notes that was.
pub(super) fn repair(connector: &dyn Connector, target_dir: &Path) -> Result<usize, Error> {
    let mut state = read_vault(target_dir)?;
    let left = state.extra.get(LEFT_KEY).and_then(Value::as_array);
    let is_left = |name: &str| left.is_none_or(|left| left.iter().any(|n| n == name));
    let mut zones: IndexMap<Option<String>, Vec<String>> = IndexMap::new();
    for (name, entry) in state.notes.iter().filter(|(name, _)| is_left(name)) {
        let zone = zones.entry(entry.shared_zone_owner.clone()).or_default();
        zone.push(name.clone());
    }
    // A note in Recently Deleted is merged there like any other.
    let trashed = state.trashed.iter().flat_map(|trashed| trashed.keys());
    for name in trashed.filter(|name| is_left(name) && !state.notes.contains_key(*name)) {
        zones.entry(None).or_default().push(name.clone());
    }
    if left.is_some() && zones.is_empty() {
        return Ok(0);
    }

    let remote = resolve_folder_account(connector, target_dir, state.account.as_ref())?;
    let mut sent = 0;
    let mut left = Vec::new();
    for (owner, names) in &zones {
        let zone = note_zone(owner.as_deref());
        let (records, unanswered) = remote.db.lookup_records_and_failures(&zone, names)?;
        left.extend(unanswered.into_iter().map(|(name, _)| name));
        let mut updates = Vec::new();
        for (record, doc) in records.iter().filter_map(|r| Some((r, out_of_order(r)?))) {
            updates.extend(repaired(record, doc, &own_replica(&mut state)?));
        }
        let results = remote.db.update_records_independently(&zone, &updates)?;
        for (update, result) in updates.iter().zip(results) {
            match result {
                RecordUpdateResult::Ok(record) => {
                    sent += 1;
                    follow_change_tag(&mut state, update, &record);
                }
                RecordUpdateResult::Rejected { server_error_code, .. } if server_error_code == "CONFLICT" => {
                    left.push(update.record_name.clone());
                }
                // Shared by someone who lets it only be read, say: theirs to send.
                RecordUpdateResult::Rejected { .. } => {}
            }
        }
    }
    state.extra.insert(LEFT_KEY.to_owned(), json!(left));
    write_clone_state(target_dir, &state)?;
    Ok(sent)
}

/// A note's document when its replica table is out of order; `None` too for
/// one this tool would not edit either.
fn out_of_order(record: &CloudKitRecord) -> Option<NoteDocument> {
    let text = record.fields.get("TextDataEncrypted")?.value.as_str()?;
    let raw = decompress_note_document(&js::base64_decode(text)).ok()?;
    if record.is_deleted() || !note_document_round_trips(&raw) {
        return None;
    }
    parse_note_document(&raw).ok().filter(|doc| !replicas_in_order(doc))
}

fn repaired(record: &CloudKitRecord, mut doc: NoteDocument, replica: &[u8; 16]) -> Option<RecordUpdate> {
    repair_replica_order(&mut doc, replica).ok()?;
    let value = js::base64_encode(&compress_note_document(&encode_note_document(&doc).ok()?));
    let mut fields = UpdateFields::new();
    fields.insert("TextDataEncrypted".to_owned(), UpdateFieldValue::new(json!(value)));
    if let Some(asset) = record.fields.get("TextDataAsset").filter(|f| !f.value.is_null()) {
        fields.insert("TextDataAsset".to_owned(), UpdateFieldValue::new(asset.value.clone()));
    }
    Some(RecordUpdate {
        record_name: record.record_name.clone(),
        record_type: record.record_type.clone(),
        record_change_tag: record.record_change_tag.clone().unwrap_or_default(),
        fields,
        parent_record_name: record.parent_record_name.clone(),
    })
}
