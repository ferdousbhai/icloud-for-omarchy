//! `push` (and the plan `status` shares). Originally derived from icloud-md.
//! Refusal strings live in `plan.rs`.
//!
//! Plan entries carry an [`Action`] that [`execute`] interprets.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use indexmap::IndexMap;
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize};

use super::plan::{
    PlanEntry, PlanEntryKind, PlanResolution, PrepareRefusal, Refusal, RetitleRefusal, SharedWriteRefusal,
    TextUpdateRefusal, count_unchanged_notes,
};
use super::remote::{Connector, Remote, resolve_folder_account};
use super::{
    Error, NoticeLevel, PENDING_DIRS_KEY, SyncNotice, is_in_trash, is_purged, remote_body_matches_base,
    unshared_note_ids,
};
use crate::cloudkit::{
    CloudKitRecord, CreateExtras, Database, NoteZone, RecordOp, RecordUpdate, RecordUpdateResult, Transport,
    UpdateFieldValue, UpdateFields, note_zone,
};
use crate::diff3::{has_conflict_markers, merge_note_versions};
use crate::doc::attach::{MAX_NEW_ATTACHMENT_BYTES, image_dimensions};
use crate::doc::decode::{ClassifyOptions, DecodedNote, NoteDecodeResult, classify_note_record, is_deleted};
use crate::doc::document::{
    ApplyTextEditOptions, apply_text_edit, build_initial_note_document, compute_splices, delete_attachment_placeholder,
    encode_note_document, insert_attachment_placeholder, mark_attachment_placeholder, note_document_round_trips,
    parse_note_document, validate_document_invariants,
};
use crate::doc::embeds::{
    AttachmentReference, EmbedRepresentation, EmbedSlot, OBJECT_REPLACEMENT_CHARACTER, TABLE_UTI,
    attachment_link_spellings, embed_slots_of, has_attachment_link_to, has_embed_marker, has_unknown_content_marker,
    may_add_embeds, plan_embed_representations, plan_new_embeds, unplaced_content,
};
use crate::doc::encode::{
    DEFAULT_FOLDER_RECORD_NAME, NewAttachmentFields, TRASH_FOLDER_RECORD_NAME, build_attachment_create_fields,
    build_folder_create_fields, build_media_create_fields, build_note_create_fields, build_note_move_fields,
    build_note_trash_fields, build_note_update_fields, build_table_create_fields,
};
use crate::doc::format::{FormatParagraph, decode_note_format, note_holds_format};
use crate::doc::proto::topotext::{AttachmentInfo, AttributeRun};
use crate::doc::reconcile::{reconcile_edited_note_format, reconcile_note_format};
use crate::doc::table_edit::prepare_table_attachment_update;
use crate::doc::table_new::new_table_document;
use crate::doc::text::{compress_note_document, decode_note_string, decompress_note_document};
use crate::js::{self, posix};
use crate::md::check;
use crate::md::frontmatter::{
    NOTE_TITLE_KEY, frontmatter_readable, join_frontmatter, read_note_id, read_note_title, set_note_id,
    split_frontmatter,
};
use crate::md::parse::{ParseRefusal, ParsedNoteMarkdown, parse_note_markdown};
use crate::md::title::{
    carried_title_spelling, representability_problem, restore_title_paragraph_text, title_from_note_file_name,
    title_is_representable, title_paragraph_from_filename,
};
use crate::vault::attachments::{
    remove_attachments_for_note, remove_table_attachments_for_note, resolve_new_attachment_file, safe_unlink,
};
use crate::vault::base::{
    merge_base, read_base_copy, read_sent_copy, remove_base_copy, write_base_copy, write_sent_copy,
};
use crate::vault::commits::{Committed, Version};
use crate::vault::epoch::record_epoch;
use crate::vault::folders::{PlannedFolder, plan_folder_creates, relocate_note_attachments};
use crate::vault::history::{
    VersionSnapshotInput, history_record_names, latest_version, record_version, recording_suppressed, without_recording,
};
use crate::vault::layout::{PreviousLayout, StateDirInfo, note_dir_of, reference_record_name, state_dir_index};
use crate::vault::local::{
    LocalFileState, LocalNote, apply_note_file_times, local_file_state, modification_date_of, mtime_ms,
    read_local_note, read_text, split_options, write_note_file,
};
use crate::vault::migrate::{read_vault, require_vault};
use crate::vault::pairing::{UntrackedFile, pending_rename_target, resolve_note_ids, settle_pending_renames};
use crate::vault::rt;
use crate::vault::state::{
    AttachmentEntry, CloneState, FolderEntry, NoteEntry, TableAttachmentEntry, TitleMode, TrashedEntry,
    write_clone_state,
};

/// The body plus formatting a push builds a document from (`{text,
/// paragraphs}`).
pub type NoteText = ParsedNoteMarkdown;

/// `PushOptions`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PushOptions {
    pub dry_run: bool,
    /// Push even when most of the vault's notes would be deleted
    /// ([`too_many_deletions`]).
    pub allow_deletes: bool,
    /// Send only what was committed (`vault::commits`), which is how the
    /// Notes app pushes; else every change here.
    pub committed: bool,
}

/// More than a few deletions that are also most of the notes tracked: what
/// note files gone by accident look like (a folder moved, a disk not
/// mounted, another sync tool's mistake) far more often than a clear-out.
/// The rule icloud-reminders' folder uses for a list.
pub fn too_many_deletions(deletions: usize, tracked: usize) -> bool {
    deletions > 3 && deletions * 2 > tracked
}

/// What a dry run says where `command` itself would refuse.
pub(super) fn too_many_notice(deletions: usize, total: usize, command: &str) -> SyncNotice {
    SyncNotice {
        level: NoticeLevel::Warn,
        message: format!(
            "{deletions} of the {total} notes tracked here have no file any more (or an empty one): a {command} \
             refuses to delete that many unless it is run with --yes"
        ),
    }
}

/// `ExecuteOutcome`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecuteOutcome {
    pub succeeded: bool,
    pub message: String,
    /// Nothing was done, and nothing failed: the next push takes it up.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skipped: bool,
}

impl ExecuteOutcome {
    fn ok(message: impl Into<String>) -> Self {
        ExecuteOutcome {
            succeeded: true,
            message: message.into(),
            skipped: false,
        }
    }

    /// The file was saved again after the plan read it: writing the merge
    /// planned from the older text would undo that save.
    fn changed_since_planned(file: &str) -> Self {
        ExecuteOutcome {
            succeeded: true,
            message: format!("{file}: changed here while it was being pushed - not sent yet"),
            skipped: true,
        }
    }

    fn failed(message: impl Into<String>) -> Self {
        ExecuteOutcome {
            succeeded: false,
            message: message.into(),
            skipped: false,
        }
    }
}

/// `PushEntryResult`: a serialized plan entry plus, after a real push, what
/// executing it did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushEntryResult {
    #[serde(flatten)]
    pub entry: PlanEntry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<ExecuteOutcome>,
}

/// `PushResult`. Key order: dryRun, pushed, entries, unchanged, notices - a
/// dry run omits `pushed`, and an empty real push has `pushed: 0` last
/// (runPush's early return spreads it after `notices`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushResult {
    pub dry_run: bool,
    #[serde(default)]
    pub pushed: Option<usize>,
    pub entries: Vec<PushEntryResult>,
    pub unchanged: usize,
    pub notices: Vec<SyncNotice>,
}

impl PushResult {
    /// What each change that was tried and failed said: iCloud rejected it,
    /// or something it depends on failed. Such a push still reports its
    /// result, and exits 1.
    pub fn failures(&self) -> Vec<&str> {
        self.entries
            .iter()
            .filter_map(|e| e.outcome.as_ref())
            .filter(|o| !o.succeeded)
            .map(|o| o.message.as_str())
            .collect()
    }
}

impl Serialize for PushResult {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("dryRun", &self.dry_run)?;
        let pushed_last = self.entries.is_empty();
        if let (Some(pushed), false) = (self.pushed, pushed_last) {
            map.serialize_entry("pushed", &pushed)?;
        }
        map.serialize_entry("entries", &self.entries)?;
        map.serialize_entry("unchanged", &self.unchanged)?;
        map.serialize_entry("notices", &self.notices)?;
        if let (Some(pushed), true) = (self.pushed, pushed_last) {
            map.serialize_entry("pushed", &pushed)?;
        }
        map.end()
    }
}

/// `sharedNoteWriteRefusal`.
fn shared_note_write_refusal(state: &CloneState, entry: &NoteEntry) -> Option<SharedWriteRefusal> {
    let owner = entry.shared_zone_owner.as_ref()?;
    let folder = entry
        .folder_record_name
        .as_ref()
        .and_then(|f| state.folders.as_ref().and_then(|folders| folders.get(f)));
    match folder {
        Some(folder) if folder.shared_zone_owner.as_ref() == Some(owner) => {
            (folder.permission.as_deref() == Some("READ_ONLY")).then_some(SharedWriteRefusal::ReadOnlyFolder)
        }
        _ => Some(SharedWriteRefusal::IndividuallyShared),
    }
}

// --- the plan's executable half ---------------------------------------------------

/// The retitle payload a move carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retitle {
    pub payload_base64: String,
    pub plain_text: String,
}

/// What executing a ready (or noop) entry does - icloud-md's `execute`.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    CreateFolder(PlannedFolder),
    RenameFolder {
        rename: FolderRename,
        record: Box<CloudKitRecord>,
    },
    /// After its notes were trashed or moved out.
    DeleteFolder {
        record_name: String,
        dir: String,
        record: Option<Box<CloudKitRecord>>,
        /// Notes in other folders whose CloudKit `parent` is still this one
        /// ([`reparent_notes`]).
        left_behind: Vec<String>,
    },
    Move {
        record_name: String,
        entry: NoteEntry,
        to_file: String,
        folder_record_name: String,
        /// Into another folder: the record moves.
        relocated: bool,
        /// Into another directory (its attachment files follow).
        dir_changed: bool,
        record: Box<CloudKitRecord>,
        retitle: Option<Retitle>,
        /// The moved file's text when it was edited too: pushed right
        /// after the move, against the moved record.
        edit: Option<MoveEdit>,
    },
    DeleteAlreadyGone {
        record_name: String,
        entry: NoteEntry,
    },
    DeleteAlreadyTrashed {
        record_name: String,
        entry: NoteEntry,
    },
    Delete {
        record_name: String,
        entry: NoteEntry,
        record: Box<CloudKitRecord>,
    },
    Create {
        file: String,
        local_text: String,
        payload_base64: String,
        plain_text: String,
        folder_record_name: String,
        shared_zone_owner: Option<String>,
        modification_date_ms: i64,
        /// Files the note links to, created with it as its attachments.
        new_attachments: Vec<NewAttachment>,
    },
    /// A byte-level difference with nothing to send: re-sync the base copy
    /// (and, after merging a remote change, the file and the tag).
    Rebase {
        record_name: String,
        file: String,
        local_text: String,
        merged: Option<RemoteMerge>,
    },
    /// A remote change merged into the local edit that can't go up now
    /// (conflict markers, or the merged text is refused): write it locally.
    WriteMerge {
        record_name: String,
        entry: NoteEntry,
        merged: RemoteMerge,
    },
    Update {
        record_name: String,
        entry: NoteEntry,
        zone: NoteZone,
        updates: Vec<RecordUpdate>,
        note_text_updated: bool,
        local_text: String,
        requested_title: Option<String>,
        modification_date_ms: i64,
        merged: Option<RemoteMerge>,
        /// Files newly linked from the note: uploaded and created as its
        /// attachments in the same request as `updates`.
        new_attachments: Vec<NewAttachment>,
        /// Attachments whose link is gone from the note: their records are
        /// marked deleted in the same request as `updates`.
        removed_attachments: Vec<RemovedAttachment>,
    },
}

/// A file attachment a push takes out of a note: its link is gone from the
/// note's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedAttachment {
    /// The attachment identifier the note's text named: the `Attachment`
    /// record's name, and its key in `state.attachments`.
    pub attachment_record_name: String,
    /// Vault-root-relative.
    pub file: String,
    pub name: String,
    /// Its `Attachment` and `Media` records as iCloud has them now (one
    /// that is gone or deleted already is left out).
    pub records: Vec<RemovedRecord>,
}

/// A record of a removed attachment, as looked up while planning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedRecord {
    pub record_name: String,
    pub record_type: String,
    pub record_change_tag: String,
    pub parent_record_name: Option<String>,
}

/// What a push sends to iCloud to remove attachments from a note, beside
/// the note's own update (whose text no longer holds their placeholders):
/// an update of each attachment's `Attachment` record and of its `Media`
/// record that sets `Deleted` to 1 and touches no other field. That is what
/// Apple's own apps do (measured on a real account, 2026-11-13: neither
/// record is deleted outright, and both keep every other field;
/// docs/DESIGN.md, "Removing an attachment").
fn attachment_removal_ops(removed_attachments: &[RemovedAttachment]) -> Vec<RecordOp> {
    removed_attachments
        .iter()
        .flat_map(|removed| &removed.records)
        .map(|record| {
            let mut fields = UpdateFields::new();
            fields.insert("Deleted".into(), UpdateFieldValue::new(serde_json::json!(1)));
            RecordOp::Update(RecordUpdate {
                record_name: record.record_name.clone(),
                record_type: record.record_type.clone(),
                record_change_tag: record.record_change_tag.clone(),
                fields,
                parent_record_name: record.parent_record_name.clone(),
            })
        })
        .collect()
}

/// A file or a table a push adds to a note: what is planned of the records
/// it becomes. Nothing is read or sent until the plan executes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAttachment {
    /// The attachment identifier the note's text names: the `Attachment`
    /// record's name, an uppercase UUID as Notes makes them.
    pub attachment_record_name: String,
    /// Which of the pushed text's placeholders is its own.
    slot_index: usize,
    pub content: NewContent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewContent {
    /// An `Attachment` and the `Media` record its file goes into.
    File(NewFile),
    /// An `Attachment` that holds the table's document, compressed.
    Table(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFile {
    pub media_record_name: String,
    /// Vault-root-relative.
    pub file: String,
    pub name: String,
    pub type_uti: String,
}

impl NewAttachment {
    fn reference(&self) -> AttachmentReference {
        let type_uti = match &self.content {
            NewContent::File(file) => &file.type_uti,
            NewContent::Table(_) => TABLE_UTI,
        };
        AttachmentReference {
            attachment_identifier: self.attachment_record_name.clone(),
            type_uti: type_uti.to_owned(),
        }
    }

    fn file(&self) -> Option<&NewFile> {
        match &self.content {
            NewContent::File(file) => Some(file),
            NewContent::Table(_) => None,
        }
    }

    fn is_table(&self) -> bool {
        self.file().is_none()
    }
}

/// "`verb` attachment a" for one name, "`verb` attachments a, b" for
/// several, nothing for none.
fn attachments_phrase<'a>(verb: &str, names: impl Iterator<Item = &'a str>) -> Option<String> {
    let names: Vec<&str> = names.collect();
    match names.as_slice() {
        [] => None,
        [name] => Some(format!("{verb} attachment {name}")),
        names => Some(format!("{verb} attachments {}", names.join(", "))),
    }
}

/// What the plan entry of a note that gains attachments or tables says of
/// them.
fn new_attachments_remark(new_attachments: &[NewAttachment]) -> Option<String> {
    let files = attachments_phrase(
        "adds the",
        new_attachments.iter().filter_map(|a| a.file()).map(|f| f.name.as_str()),
    );
    let tables = match new_attachments.iter().filter(|a| a.is_table()).count() {
        0 => None,
        1 => Some("adds a table".to_owned()),
        count => Some(format!("adds {count} tables")),
    };
    let remarks: Vec<String> = files.into_iter().chain(tables).collect();
    (!remarks.is_empty()).then(|| remarks.join(", "))
}

/// What the plan entry of a note that loses attachments says of them.
fn removed_attachments_remark(removed_attachments: &[RemovedAttachment]) -> Option<String> {
    attachments_phrase("removes the", removed_attachments.iter().map(|a| a.name.as_str()))
}

/// ", with its attachment and 2 tables": what a message says of what a note
/// was written with (nothing when there was nothing); `new` goes before each
/// noun.
fn with_its(new_attachments: &[NewAttachment], new: &str) -> String {
    let tables = new_attachments.iter().filter(|a| a.is_table()).count();
    let counted = [(new_attachments.len() - tables, "attachment"), (tables, "table")];
    let phrases: Vec<String> = counted
        .into_iter()
        .filter_map(|(count, noun)| match count {
            0 => None,
            1 => Some(format!("{new}{noun}")),
            n => Some(format!("{n} {new}{noun}s")),
        })
        .collect();
    match phrases.is_empty() {
        true => String::new(),
        false => format!(", with its {}", phrases.join(" and ")),
    }
}

/// What a pushed entry's message says of the attachments it added and
/// removed (nothing when there were none).
fn attachment_changes_suffix(added: &[NewAttachment], removed: &[RemovedAttachment]) -> String {
    let added = with_its(added, "new ");
    let removed = attachments_phrase(", without its", removed.iter().map(|a| a.name.as_str())).unwrap_or_default();
    added + &removed
}

fn join_remarks<const N: usize>(remarks: [Option<String>; N]) -> Option<String> {
    let remarks: Vec<String> = remarks.into_iter().flatten().collect();
    (!remarks.is_empty()).then(|| remarks.join("; "))
}

#[derive(Debug, Clone, PartialEq)]
pub struct MoveEdit {
    pub replica: [u8; 16],
}

/// A remote change diff3-merged into the local edit during planning; nothing
/// is written until the plan executes, so a preview changes no file.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteMerge {
    /// The whole merged file (frontmatter kept).
    pub file_text: String,
    /// The merged body.
    pub text: String,
    /// The remote body: the base copy after a clean merge.
    pub remote_text: String,
    pub remote_tag: String,
    pub has_conflict: bool,
    /// The file's frontmatter and body as the plan read them: the merge is
    /// written only over a file that still reads so.
    pub planned_frontmatter: String,
    pub planned_text: String,
    /// In a filename-title vault, the note's title in iCloud: the merged
    /// file takes it as its name, as a pull renames the file of a note
    /// retitled elsewhere.
    pub remote_title: Option<String>,
}

impl RemoteMerge {
    /// Whether the note's file still reads as it did when this merge was
    /// planned from it.
    fn still_as_planned(&self, target_dir: &Path, file: &str, title_mode: TitleMode) -> Result<bool, Error> {
        let Some(text) = read_text(&target_dir.join(file))? else {
            return Ok(false);
        };
        let envelope = split_frontmatter(&text, split_options(title_mode));
        Ok(envelope.frontmatter == self.planned_frontmatter && envelope.body == self.planned_text)
    }
}

/// `ExecutablePlanEntry`.
#[derive(Debug, Clone, PartialEq)]
pub struct ExecutablePlanEntry {
    pub entry: PlanEntry,
    pub action: Option<Action>,
}

impl From<PlanEntry> for ExecutablePlanEntry {
    fn from(entry: PlanEntry) -> Self {
        ExecutablePlanEntry { entry, action: None }
    }
}

impl ExecutablePlanEntry {
    fn with(entry: PlanEntry, action: Action) -> Self {
        ExecutablePlanEntry {
            entry,
            action: Some(action),
        }
    }
}

/// `BuildPushPlanResult`, plus the connection a real push executes over.
pub struct BuildPushPlanResult {
    pub state: CloneState,
    pub entries: Vec<ExecutablePlanEntry>,
    pub notices: Vec<SyncNotice>,
    pub remote: Option<Remote>,
}

struct PushCandidate {
    record_name: String,
    entry: NoteEntry,
    local_text: String,
    frontmatter: String,
    requested_title: Option<String>,
    title_only: bool,
}

struct UntrackedNote {
    file: String,
    local_text: String,
    note_id: Option<String>,
    note_title: Option<String>,
}

struct ReadyMove {
    record_name: String,
    entry: NoteEntry,
    to_file: String,
    folder_record_name: String,
    relocated: bool,
    dir_changed: bool,
    new_title: Option<String>,
    /// The moved file's body differs from the base copy.
    edited: bool,
}

struct CreateCandidate {
    file: String,
    local_text: String,
    /// `local_text` with a placeholder in place of each new attachment's
    /// link.
    document_text: String,
    new_attachments: Vec<NewAttachment>,
    folder_record_name: String,
    shared_zone_owner: Option<String>,
    /// The `apple-note-id` the file carries when no note here is tracked
    /// under it: looked up before the note is created.
    untracked_id: Option<String>,
}

// --- creates a run was cut off in ----------------------------------------------------

/// state.json's `pendingCreates`: the records a push is about to create,
/// by record name, written before the request is sent and taken out once it
/// is answered. A push that is killed (or loses the connection) in between
/// leaves its entry, and the next push asks iCloud whether the record
/// exists before it plans anything ([`settle_pending_creates`]): otherwise
/// the note's file, which nothing tracks yet, would be created a second
/// time. An unknown top-level key to an engine without it, which keeps it.
pub(super) const PENDING_CREATES_KEY: &str = "pendingCreates";

/// A record a push was creating when it was last heard of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PendingCreate {
    /// The note's file, or the folder's directory (vault-relative).
    file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shared_zone_owner: Option<String>,
    /// For a folder: its title and parent, as the create sent them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder: Option<PendingFolder>,
    /// For a note: the attachments created with it in the same request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<PendingAttachment>,
    /// And the tables, by `Attachment` record name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tables: Vec<String>,
}

impl PendingCreate {
    /// The create of, or the edit to, the note at `file`.
    fn of_note(file: &str, shared_zone_owner: Option<&str>, new_attachments: &[NewAttachment]) -> Self {
        PendingCreate {
            file: file.to_owned(),
            shared_zone_owner: shared_zone_owner.map(str::to_owned),
            folder: None,
            attachments: PendingAttachment::of(new_attachments),
            tables: new_attachments
                .iter()
                .filter(|a| a.is_table())
                .map(|a| a.attachment_record_name.clone())
                .collect(),
        }
    }
}

/// An attachment a pending note create carries: what state tracks of it
/// once the note is found to exist (the request is atomic).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PendingAttachment {
    attachment_record_name: String,
    media_record_name: String,
    /// Vault-root-relative.
    file: String,
}

impl PendingAttachment {
    fn of(new_attachments: &[NewAttachment]) -> Vec<PendingAttachment> {
        new_attachments
            .iter()
            .filter_map(|attachment| {
                attachment.file().map(|file| PendingAttachment {
                    attachment_record_name: attachment.attachment_record_name.clone(),
                    media_record_name: file.media_record_name.clone(),
                    file: file.file.clone(),
                })
            })
            .collect()
    }

    /// What state tracks of it once iCloud is known to have it. No
    /// checksum: the upload's answer never arrived.
    fn tracked_for(self, note_record_name: &str) -> (String, AttachmentEntry) {
        (
            self.attachment_record_name,
            AttachmentEntry {
                file: self.file,
                media_record_name: self.media_record_name,
                media_file_checksum: String::new(),
                note_record_name: note_record_name.to_owned(),
            },
        )
    }
}

/// Announces the attachments an edit is about to add to the note at `file`
/// ([`mark_pending_create`], under the note's record name): cut off after
/// iCloud took the request, the next push finds them there and tracks them.
fn mark_pending_attachments(
    target_dir: &Path,
    state: &mut CloneState,
    record_name: &str,
    file: &str,
    new_attachments: &[NewAttachment],
) -> Result<(), Error> {
    if new_attachments.is_empty() {
        return Ok(());
    }
    let pending = PendingCreate::of_note(file, None, new_attachments);
    mark_pending_create(target_dir, state, record_name, pending)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PendingFolder {
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_record_name: Option<String>,
}

/// What a listing of the whole private zone holds in each folder that this
/// vault doesn't track (`notes`, `folders`): the folders holding a note or
/// folder it could sync (another device put it there since the last pull),
/// and how many notes it can't (locked or unreadable ones, which pull never
/// tracks) each holds. A folder deleted here is deleted from iCloud only
/// when it holds neither.
pub(super) fn untracked_in_folders(
    records: &[CloudKitRecord],
    notes: &IndexMap<String, NoteEntry>,
    folders: Option<&IndexMap<String, FolderEntry>>,
    title_mode: TitleMode,
) -> (HashSet<String>, HashMap<String, usize>) {
    let mut syncable_in: HashSet<String> = HashSet::new();
    let mut unsyncable_in: HashMap<String, usize> = HashMap::new();
    let known = |rn: &String| notes.contains_key(rn) || folders.is_some_and(|f| f.contains_key(rn));
    for record in records
        .iter()
        .filter(|r| !r.is_deleted() && !is_in_trash(r) && !known(&r.record_name))
    {
        let field = if record.record_type == "Folder" {
            "ParentFolder"
        } else {
            "Folder"
        };
        let Some(folder) = reference_record_name(record.fields.get(field).map(|f| &f.value)) else {
            continue;
        };
        let syncable = match record.record_type.as_str() {
            "Folder" => true,
            "Note" => match classify_note_record(record, &ClassifyOptions { title_mode }) {
                NoteDecodeResult::Deleted => continue,
                NoteDecodeResult::Ok(_) => true,
                NoteDecodeResult::Unsyncable(_) => false,
            },
            _ => false,
        };
        if syncable {
            syncable_in.insert(folder);
        } else {
            *unsyncable_in.entry(folder).or_default() += 1;
        }
    }
    (syncable_in, unsyncable_in)
}

/// The attachments an edit a push cut short was adding to a note tracked at
/// the file it was announced for ([`mark_pending_attachments`]), by the
/// note's record name: what state tracks of each once iCloud is known to
/// have it, as [`settle_pending_creates`] would track it. A pull that meets
/// the note with one of them takes it at that file, rather than downloading
/// it beside it as a second copy (`name 2.ext`) and merging its link into
/// the note's file as a conflict.
pub(super) fn announced_attachments(
    state: &CloneState,
) -> Result<HashMap<String, Vec<(String, AttachmentEntry)>>, Error> {
    Ok(pending_creates(state)?
        .into_iter()
        .filter(|(record_name, create)| state.notes.get(record_name).is_some_and(|e| e.file == create.file))
        .map(|(record_name, create)| {
            let attachments = create
                .attachments
                .into_iter()
                .map(|a| a.tracked_for(&record_name))
                .collect();
            (record_name, attachments)
        })
        .collect())
}

/// The state's pending creates. Ones that cannot be read are an error: a
/// create forgotten here could be made twice.
fn pending_creates(state: &CloneState) -> Result<IndexMap<String, PendingCreate>, Error> {
    read_extra(state, PENDING_CREATES_KEY)
}

/// The map state.json keeps under `key`, empty where it has none.
pub(super) fn read_extra<T: serde::de::DeserializeOwned>(
    state: &CloneState,
    key: &str,
) -> Result<IndexMap<String, T>, Error> {
    state.extra.get(key).map_or_else(
        || Ok(IndexMap::new()),
        |value| {
            serde_json::from_value(value.clone())
                .map_err(|e| Error::CorruptStateFile(format!("state.json has a malformed {key}: {e}")))
        },
    )
}

/// Records, on disk, that `record_name` is about to be created.
fn mark_pending_create(
    target_dir: &Path,
    state: &mut CloneState,
    record_name: &str,
    pending: PendingCreate,
) -> Result<(), Error> {
    let mut all = pending_creates(state)?;
    all.insert(record_name.to_owned(), pending);
    state.extra.insert(
        PENDING_CREATES_KEY.to_owned(),
        serde_json::to_value(all).expect("pending creates serialize"),
    );
    write_clone_state(target_dir, state)?;
    crate::crash::point(crate::crash::PENDING_CREATES_WRITE);
    Ok(())
}

/// Writes `record_name` into the note file's frontmatter as its id, unless
/// it is there already.
fn stamp_note_id(target_dir: &Path, file: &str, record_name: &str, title_mode: TitleMode) -> Result<(), Error> {
    let path = target_dir.join(file);
    let text = read_text(&path)?.unwrap_or_default();
    let envelope = split_frontmatter(&text, split_options(title_mode));
    let stamped = set_note_id(&envelope.frontmatter, record_name);
    if stamped != envelope.frontmatter {
        write_note_file(&path, &join_frontmatter(&stamped, &envelope.body))?;
    }
    Ok(())
}

/// What a push that was cut off while creating records left open: each is
/// looked up. A note that exists is tracked at its file (the one the create
/// was for, or the untracked file that already carries the id), as the push
/// would have tracked it; a folder that exists is recorded. One that does
/// not exist was never created, and the plan creates it as it would have.
/// A lookup iCloud answers an error for fails the push: whether the record
/// exists decides between creating it and creating it twice.
fn settle_pending_creates<T: Transport>(
    db: &Database<T>,
    target_dir: &Path,
    state: &mut CloneState,
) -> Result<Vec<String>, Error> {
    let mut pending = pending_creates(state)?;
    // A create in a zone that is no longer shared with this account (a pull
    // since found the share gone): whatever iCloud made there is the
    // owner's, and asking would only fail, every push from then on. The
    // file is left as it is, a note of this account's own to the plan.
    pending.retain(|_, create| {
        create
            .shared_zone_owner
            .as_ref()
            .is_none_or(|owner| state.sharer_homes.as_ref().is_some_and(|h| h.contains_key(owner)))
    });
    let mut zones: IndexMap<Option<String>, Vec<String>> = IndexMap::new();
    for (record_name, create) in &pending {
        let names = zones.entry(create.shared_zone_owner.clone()).or_default();
        names.push(record_name.clone());
        names.extend(create.attachments.iter().map(|a| a.attachment_record_name.clone()));
        names.extend(create.tables.iter().cloned());
    }
    // The note files settling takes out of the vault (a preview only says so).
    let mut removed: Vec<String> = Vec::new();
    let mut found: HashMap<String, CloudKitRecord> = HashMap::new();
    for (owner, names) in &zones {
        let (records, failures) = db.lookup_records_and_failures(&note_zone(owner.as_deref()), names)?;
        if let Some((name, code)) = failures.first() {
            return Err(crate::cloudkit::CkError::request_failed(format!(
                "records/lookup answered {code} for {name}, which an earlier push may have created"
            ))
            .into());
        }
        found.extend(records.into_iter().map(|r| (r.record_name.clone(), r)));
    }
    for (record_name, create) in pending {
        let Some(record) = found.get(&record_name).filter(|r| !is_deleted(r)) else {
            continue;
        };
        if let Some(folder) = create.folder {
            state.folders.get_or_insert_with(IndexMap::new).insert(
                record_name,
                FolderEntry {
                    name: folder.title,
                    parent_record_name: folder.parent_record_name,
                    dir_name: posix::basename(&create.file).to_owned(),
                    shared_zone_owner: None,
                    permission: None,
                },
            );
            continue;
        }
        // Tracked at the announced file: an edit that was adding
        // attachments to the note (or a create recorded all but its last
        // step). The request is atomic, so an attachment iCloud has means
        // all of it went through: each is tracked at its file, and its link
        // stands for it.
        if state.notes.get(&record_name).is_some_and(|e| e.file == create.file) {
            let mut tracked_any = false;
            let exists = |name: &String| found.get(name).is_some_and(|r| !is_deleted(r));
            for table in create.tables.iter().filter(|table| exists(table)) {
                tracked_any |= track_new_table(state, table, &record_name);
            }
            for attachment in create.attachments {
                let known = state
                    .attachments
                    .as_ref()
                    .is_some_and(|a| a.contains_key(&attachment.attachment_record_name));
                if !known && exists(&attachment.attachment_record_name) {
                    track_new_attachments(state, vec![attachment.tracked_for(&record_name)]);
                    tracked_any = true;
                }
            }
            if tracked_any {
                adopt_pushed_text(target_dir, state, &record_name, record)?;
            }
            continue;
        }
        let tracked_elsewhere = state.notes.values().any(|e| e.file == create.file);
        // Tracked already: a pull in between took it for a note new to the
        // vault and wrote it a file of its own. The file the note was made
        // in is the note's; the pulled one, still as the pull wrote it,
        // goes. Left there, one of the two would be created as a second
        // note. (A pulled file edited since stays: its text is nowhere
        // else.) The attachments the pull downloaded for it, under other
        // names, are the files the note was made with: tracking goes back
        // to those.
        if let Some(pulled) = state.notes.get(&record_name).cloned() {
            let mode = state.mode();
            if !tracked_elsewhere
                && target_dir.join(&create.file).is_file()
                && local_file_state(target_dir, &pulled, &record_name, mode)? == LocalFileState::Clean
            {
                let write = !recording_suppressed();
                if write {
                    stamp_note_id(target_dir, &create.file, &record_name, mode)?;
                    safe_unlink(&target_dir.join(&pulled.file))?;
                }
                removed.push(pulled.file);
                if let Some(entry) = state.notes.get_mut(&record_name) {
                    entry.file = create.file;
                }
                let attachments = state.attachments.get_or_insert_with(IndexMap::new);
                for made_with in create.attachments {
                    let Some(downloaded) = attachments
                        .get(&made_with.attachment_record_name)
                        .filter(|a| a.note_record_name == record_name && a.file != made_with.file)
                        .map(|a| a.file.clone())
                    else {
                        continue;
                    };
                    if !target_dir.join(&made_with.file).is_file() {
                        continue;
                    }
                    attachments[&made_with.attachment_record_name].file = made_with.file;
                    if write && !attachments.values().any(|a| a.file == downloaded) {
                        safe_unlink(&target_dir.join(&downloaded))?;
                    }
                }
            }
            continue;
        }
        // The file the create was for, unless something else tracks it by
        // now; else where a file carrying the new id is.
        let file = if !tracked_elsewhere && target_dir.join(&create.file).is_file() {
            Some(create.file.clone())
        } else {
            super::pull::note_id_claimants(target_dir, &state.notes, &record_name, state.mode())?
                .into_iter()
                .next()
        };
        let Some(file) = file else {
            continue;
        };
        // No base copy: the file reads as edited, and the plan compares it
        // with the record (nothing to send when they agree).
        if !recording_suppressed() {
            stamp_note_id(target_dir, &file, &record_name, state.mode())?;
        }
        // Its attachments were created with it: each link in the file
        // stands for one, as after the push that made them. (No checksum:
        // the upload's answer never arrived.)
        let attachments = create.attachments.into_iter();
        track_new_attachments(state, attachments.map(|a| a.tracked_for(&record_name)).collect());
        for table in &create.tables {
            track_new_table(state, table, &record_name);
        }
        state.notes.insert(
            record_name,
            NoteEntry {
                file,
                record_change_tag: record.record_change_tag.clone().unwrap_or_default(),
                modification_date: modification_date_of(record),
                folder_record_name: reference_record_name(record.fields.get("Folder").map(|f| &f.value)),
                shared_zone_owner: create.shared_zone_owner,
                ..Default::default()
            },
        );
    }
    state.extra.remove(PENDING_CREATES_KEY);
    Ok(removed)
}

/// After a push that added attachments to a note was cut off, and iCloud
/// turns out to have them: when the note in iCloud reads exactly as its file
/// does (the links standing for the attachments), the file is what that push
/// sent, so the note is at this version and the file is its base copy.
/// Otherwise (edited here since, or changed in iCloud too) tracking stays
/// where it was, and the next pull merges the two.
fn adopt_pushed_text(
    target_dir: &Path,
    state: &mut CloneState,
    record_name: &str,
    record: &CloudKitRecord,
) -> Result<(), Error> {
    let title_mode = state.mode();
    let Some(file) = state.notes.get(record_name).map(|e| e.file.clone()) else {
        return Ok(());
    };
    let Some(text) = read_text(&target_dir.join(&file))? else {
        return Ok(());
    };
    let body = split_frontmatter(&text, split_options(title_mode)).body;
    let NoteDecodeResult::Ok(decoded) = classify_note_record(record, &ClassifyOptions { title_mode }) else {
        return Ok(());
    };
    let tracked = TrackedAttachments::of(state, record_name, &file);
    let same = plan_embed_representations(&body, &decoded.embed_slots, &tracked.links, &body).is_ok_and(|plan| {
        plan.new_links.is_empty()
            && plan.new_tables.is_empty()
            && plan.removed_slots.is_empty()
            && plan.reconstructed_body_text == decoded.markdown_text
    });
    if !same {
        return Ok(());
    }
    if !recording_suppressed() {
        write_base_copy(target_dir, record_name, &body)?;
    }
    if let Some(entry) = state.notes.get_mut(record_name) {
        entry.record_change_tag = record.record_change_tag.clone().unwrap_or_default();
        if let ms @ 1.. = modification_date_of(record) {
            entry.modification_date = ms;
        }
    }
    Ok(())
}

/// `listUntrackedMarkdownFiles`: untracked `.md` files anywhere in the vault
/// (dot-directories and `attachments/` skipped), sorted.
pub(crate) fn list_untracked_markdown_files(
    target_dir: &Path,
    notes: &IndexMap<String, NoteEntry>,
) -> Result<Vec<String>, Error> {
    Ok(untracked_files(walk_vault(target_dir)?.files, notes))
}

/// `files` without the tracked ones, sorted.
fn untracked_files(mut files: Vec<String>, notes: &IndexMap<String, NoteEntry>) -> Vec<String> {
    let tracked: HashSet<&str> = notes.values().map(|e| e.file.as_str()).collect();
    files.retain(|file| !tracked.contains(file.as_str()));
    files.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    files
}

/// What [`walk_vault`] finds, relative to the vault's directory.
#[derive(Default)]
struct VaultWalk {
    /// Every directory that could be a folder's.
    dirs: HashSet<String>,
    /// `attachments/` directories that hold `.md` files (which are not
    /// notes there).
    attachments_with_notes: Vec<String>,
    /// `.md` files.
    files: Vec<String>,
    /// Syncthing conflict copies ([`is_sync_conflict_name`]), of any
    /// extension: never note files.
    conflicts: Vec<String>,
}

/// Whether `name` is a copy Syncthing made of a file two devices changed at
/// once: `<name>.sync-conflict-<YYYYMMDD>-<HHMMSS>-<device>.<ext>` (the
/// device is 7 letters or digits; the extension may be absent). Such a copy
/// of a note carries the note's id, so read as a note file it would be
/// pushed as a new note, or taken for the note itself once its file is gone.
pub(crate) fn is_sync_conflict_name(name: &str) -> bool {
    const MARKER: &str = ".sync-conflict-";
    name.match_indices(MARKER).any(|(at, _)| {
        let rest = &name.as_bytes()[at + MARKER.len()..];
        let digits = |range: std::ops::Range<usize>| rest[range].iter().all(u8::is_ascii_digit);
        rest.len() >= 23
            && digits(0..8)
            && rest[8] == b'-'
            && digits(9..15)
            && rest[15] == b'-'
            && rest[16..23].iter().all(u8::is_ascii_alphanumeric)
            && matches!(rest.get(23), None | Some(b'.'))
    })
}

/// The vault's directories and `.md` files, relative to `target_dir`, with
/// dot-entries and `attachments/` directories skipped, and Syncthing's
/// conflict copies kept apart.
fn walk_vault(target_dir: &Path) -> Result<VaultWalk, Error> {
    fn walk(target_dir: &Path, dir: &str, found: &mut VaultWalk) -> Result<(), Error> {
        let entries = match std::fs::read_dir(target_dir.join(dir)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let file_type = entry.file_type()?;
            let attachments = name.to_lowercase() == "attachments";
            let relative = if dir.is_empty() { name } else { format!("{dir}/{name}") };
            if attachments && entry.path().is_dir() {
                let holds_notes = std::fs::read_dir(entry.path())
                    .into_iter()
                    .flatten()
                    .flatten()
                    .any(|f| ends_with_md(&f.file_name().to_string_lossy()));
                if holds_notes {
                    found.attachments_with_notes.push(relative);
                }
            } else if file_type.is_dir() {
                walk(target_dir, &relative, found)?;
                found.dirs.insert(relative);
            } else if file_type.is_file() {
                if is_sync_conflict_name(posix::basename(&relative)) {
                    found.conflicts.push(relative);
                } else if ends_with_md(&relative) {
                    found.files.push(relative);
                }
            }
        }
        Ok(())
    }
    let mut found = VaultWalk::default();
    walk(target_dir, "", &mut found)?;
    Ok(found)
}

pub(super) fn ends_with_md(name: &str) -> bool {
    name.len() >= 3 && name.as_bytes()[name.len() - 3..].eq_ignore_ascii_case(b".md")
}

/// A folder directory renamed here (`from` gone, `to` new beside it).
#[derive(Debug, Clone, PartialEq)]
pub struct FolderRename {
    pub record_name: String,
    pub from: String,
    pub to: String,
}

/// Own folders whose directory is gone: renamed, when its notes all turn up
/// in one new directory beside it (or, emptied, when it and one new empty
/// directory are the only candidates there), else deleted. Renames come
/// shallowest first; deletes deepest first.
/// `move_pairs` are (record name, entry, file it moved to); `untracked_dirs`
/// the directories holding untracked note files.
pub fn plan_folder_dir_changes(
    dir_index: &IndexMap<String, StateDirInfo>,
    dirs_on_disk: &HashSet<String>,
    notes: &IndexMap<String, NoteEntry>,
    move_pairs: &[(String, NoteEntry, String)],
    untracked_dirs: &HashSet<String>,
) -> (Vec<FolderRename>, Vec<(String, String)>) {
    let mut own: Vec<(&String, &String)> = dir_index
        .iter()
        .filter_map(|(dir, info)| match info {
            StateDirInfo::Folder {
                folder_record_name,
                shared_zone_owner: None,
                ..
            } if folder_record_name != DEFAULT_FOLDER_RECORD_NAME && folder_record_name != TRASH_FOLDER_RECORD_NAME => {
                Some((dir, folder_record_name))
            }
            _ => None,
        })
        .collect();
    own.sort_by_key(|(dir, _)| dir.split('/').count());
    let mut new_dirs: HashSet<&String> = dirs_on_disk.iter().filter(|d| !dir_index.contains_key(*d)).collect();
    let parent_of = |dir: &str| note_dir_of(dir).to_owned();
    let has_notes = |dir: &str| untracked_dirs.contains(dir);
    let missing_empty =
        |dir: &&String| !dirs_on_disk.contains(*dir) && !notes.values().any(|n| note_dir_of(&n.file) == **dir);

    let mut renames: Vec<FolderRename> = Vec::new();
    let mut deletes: Vec<(String, String)> = Vec::new();
    for (dir, record_name) in &own {
        // Under a folder renamed here, it went along.
        let mapped = renames.iter().find_map(|r| {
            dir.strip_prefix(&format!("{}/", r.from))
                .map(|rest| format!("{}/{rest}", r.to))
        });
        if dirs_on_disk.contains(*dir) || mapped.as_ref().is_some_and(|m| dirs_on_disk.contains(m)) {
            continue;
        }
        let parent = parent_of(dir);
        let parent = renames
            .iter()
            .find_map(|r| {
                (parent == r.from).then(|| r.to.clone()).or_else(|| {
                    parent
                        .strip_prefix(&format!("{}/", r.from))
                        .map(|rest| format!("{}/{rest}", r.to))
                })
            })
            .unwrap_or(parent);
        let notes_here: Vec<&String> = notes
            .iter()
            .filter(|(_, n)| note_dir_of(&n.file) == **dir)
            .map(|(rn, _)| rn)
            .collect();
        let targets: HashSet<String> = move_pairs
            .iter()
            .filter(|(_, entry, _)| note_dir_of(&entry.file) == **dir)
            .map(|(_, _, to)| note_dir_of(to))
            .collect();
        let to = if notes_here.is_empty() {
            let gone = own
                .iter()
                .map(|(d, _)| d)
                .filter(|d| parent_of(d) == parent_of(dir) && missing_empty(d))
                .count();
            let fresh: Vec<&&String> = new_dirs
                .iter()
                .filter(|d| parent_of(d) == parent && !has_notes(d))
                .collect();
            (gone == 1 && fresh.len() == 1).then(|| (*fresh[0]).clone())
        } else if targets.len() == 1 {
            let to = targets.into_iter().next().unwrap_or_default();
            let all_moved_there = notes_here.iter().all(|rn| {
                move_pairs.iter().any(|(m, _, t)| m == *rn && note_dir_of(t) == to)
                    || !move_pairs.iter().any(|(m, _, _)| m == *rn)
            });
            (all_moved_there && new_dirs.contains(&to) && parent_of(&to) == parent).then_some(to)
        } else {
            None
        };
        match to {
            Some(to) => {
                new_dirs.retain(|d| **d != to);
                renames.push(FolderRename {
                    record_name: (*record_name).clone(),
                    from: (*dir).clone(),
                    to,
                });
            }
            None => deletes.push(((*dir).clone(), (*record_name).clone())),
        }
    }
    deletes.sort_by_key(|(dir, _)| std::cmp::Reverse(dir.split('/').count()));
    (renames, deletes)
}

/// `titleExpressedByFile`: `apple-note-title` when the file carried one,
/// else what its name spells.
pub fn title_expressed_by_file(file: &str, recorded_titles: &HashMap<String, String>) -> String {
    recorded_titles
        .get(file)
        .cloned()
        .unwrap_or_else(|| title_from_note_file_name(file))
}

fn retitle_remark(title: &str) -> String {
    if title_is_representable(title) {
        format!("retitled to \"{title}\" - the next \"pull\" renames this file to match")
    } else {
        format!(
            "retitled to \"{title}\" - {}, so it stays in \"{NOTE_TITLE_KEY}\"",
            representability_problem(title).unwrap_or_else(|| "a file name can't hold it".into())
        )
    }
}

/// `requestedRetitle`: what an `apple-note-title` asks to change, if
/// anything.
fn requested_retitle(classified: &DecodedNote, requested_title: Option<&str>) -> Option<String> {
    let requested = requested_title?;
    if !classified.title_stripped {
        return None;
    }
    let current = classified
        .format
        .as_ref()
        .and_then(|f| f.first())
        .map(|p| p.text.as_str());
    if Some(requested) == current {
        None
    } else {
        Some(requested.to_owned())
    }
}

/// `buildPushPlan`.
pub fn build_push_plan(
    connector: &dyn Connector,
    target_dir: &Path,
    on_status: &mut dyn FnMut(&str),
    committed: Option<&Committed>,
) -> Result<BuildPushPlanResult, Error> {
    match plan_push(Some(connector), target_dir, on_status, committed)? {
        Planned::Plan(plan) => Ok(plan),
        Planned::Local(_) => unreachable!("a plan with a connector connects when it needs to"),
    }
}

/// One change made here that iCloud does not have: what a commit marks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalChange {
    /// What the change is to, whatever happens to its file meanwhile: the
    /// note's or folder's record name, or a path for one iCloud has not seen.
    #[serde(skip)]
    pub key: String,
    pub kind: PlanEntryKind,
    pub file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_file: Option<String>,
    #[serde(skip)]
    pub version: Version,
}

impl LocalChange {
    fn new(key: String, kind: PlanEntryKind, file: &str, text: Option<&str>) -> Self {
        LocalChange {
            key,
            kind,
            file: file.to_owned(),
            previous_file: None,
            version: Version {
                file: file.to_owned(),
                text: text.map(str::to_owned),
                title: None,
            },
        }
    }

    fn from(mut self, previous_file: &str) -> Self {
        self.previous_file = Some(previous_file.to_owned());
        self
    }

    /// Whether it is to a folder itself, which holds no text.
    pub fn is_folder(&self) -> bool {
        matches!(
            self.kind,
            PlanEntryKind::CreateFolder | PlanEntryKind::RenameFolder | PlanEntryKind::DeleteFolder
        )
    }

    /// Whether the change is to `path`, or to something in it.
    pub fn touches(&self, path: &str) -> bool {
        [Some(&self.file), self.previous_file.as_ref()]
            .into_iter()
            .flatten()
            .any(|file| path.is_empty() || is_in_dir(file, path))
    }
}

/// Whether `file` is `dir`, or somewhere in it.
pub(crate) fn is_in_dir(file: &str, dir: &str) -> bool {
    file.strip_prefix(dir)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// What changed here since the last sync, found from the vault alone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalChanges {
    pub changes: Vec<LocalChange>,
    /// The changes a push would refuse as they are (conflict markers, an
    /// empty new file, a note someone else shares, ...), with why.
    pub refused: Vec<PlanEntry>,
    pub notices: Vec<SyncNotice>,
    /// A pull was cut short, and nothing can be told until one has finished.
    pub unfinished_pull: bool,
    /// The notes of this account that are tracked.
    pub own: usize,
}

/// The plan `push --dry-run` makes, stopped where it would first connect to
/// iCloud. It takes no connector, so it cannot connect, and writes nothing.
pub fn local_changes(target_dir: &Path) -> Result<LocalChanges, Error> {
    match without_recording(|| plan_push(None, target_dir, &mut |_| {}, None))? {
        Planned::Local(changes) => Ok(changes),
        Planned::Plan(plan) => Ok(LocalChanges {
            changes: Vec::new(),
            own: own_notes(&plan.state),
            unfinished_pull: plan.state.extra.contains_key(PENDING_DIRS_KEY),
            refused: plan.entries.into_iter().map(|e| e.entry).collect(),
            notices: plan.notices,
        }),
    }
}

/// The notes tracked that nobody else shares.
fn own_notes(state: &CloneState) -> usize {
    state.notes.values().filter(|n| n.shared_zone_owner.is_none()).count()
}

// A return value, moved once: boxing the plan buys nothing.
#[allow(clippy::large_enum_variant)]
enum Planned {
    Plan(BuildPushPlanResult),
    /// Planning got to where it needs iCloud with no connector.
    Local(LocalChanges),
}

/// [`build_push_plan`]; with no connector, only its local half.
fn plan_push(
    connector: Option<&dyn Connector>,
    target_dir: &Path,
    on_status: &mut dyn FnMut(&str),
    committed: Option<&Committed>,
) -> Result<Planned, Error> {
    // A preview (status, push --dry-run) writes nothing, a migration included:
    // it reads a layout 3 vault where it is.
    let mut state = if recording_suppressed() {
        read_vault(target_dir)?
    } else {
        let state = require_vault(target_dir, on_status)?;
        // A real push holds the vault's lock: what a killed run left
        // half-written goes.
        crate::vault::local::remove_stale_temporaries_in_vault(
            target_dir,
            &crate::vault::layout::previous_layout_dirs(PreviousLayout::of(&state)),
        );
        state
    };
    let title_mode = state.mode();
    // Before anything is read off the vault: what an earlier push may have
    // created without getting to record it.
    let mut connected: Option<Remote> = None;
    let mut settled_away: Vec<String> = Vec::new();
    if let Some(connector) = connector
        && state.extra.contains_key(PENDING_CREATES_KEY)
    {
        let remote = resolve_folder_account(connector, target_dir, state.account.as_ref())?;
        settled_away = settle_pending_creates(&remote.db, target_dir, &mut state)?;
        if !recording_suppressed() {
            write_clone_state(target_dir, &state)?;
            crate::crash::point(crate::crash::PENDING_CREATES_CLEAR);
        }
        connected = Some(remote);
    }
    // A pull killed while it laid out new folders: its directories are no
    // folders to make (`PENDING_DIRS_KEY`). The next pull finishes it.
    if state.extra.contains_key(PENDING_DIRS_KEY) {
        return Ok(Planned::Plan(BuildPushPlanResult {
            state,
            entries: Vec::new(),
            notices: vec![SyncNotice {
                level: NoticeLevel::Warn,
                message: "A pull was cut short while it put new folders in place - nothing is pushed until a pull \
                          has finished"
                    .into(),
            }],
            remote: connected,
        }));
    }
    let mut planning_mutated_state = settle_pending_renames(target_dir, &mut state.notes, false, title_mode)?.changed;

    let mut entries: Vec<ExecutablePlanEntry> = Vec::new();
    let dir_index = state_dir_index(PreviousLayout::of(&state));
    let filename_as_title = title_mode == TitleMode::Filename;
    let mut notices: Vec<SyncNotice> = Vec::new();

    for entry in state.notes.values() {
        let Some(target) = pending_rename_target(entry) else {
            continue;
        };
        let mut plan_entry = PlanEntry::refused(PlanEntryKind::Rename, entry.file.clone(), Refusal::PendingRename);
        plan_entry.pending_rename = Some(target);
        entries.push(plan_entry.into());
    }

    let VaultWalk {
        dirs: dirs_on_disk,
        attachments_with_notes: mut attachments_dirs,
        mut files,
        conflicts: mut conflict_copies,
    } = walk_vault(target_dir)?;
    // A preview leaves on disk what settling a cut-off create removes.
    files.retain(|file| !settled_away.contains(file));
    // `attachments/` holds attachment files, never notes: say so rather than
    // skip notes put there in silence.
    attachments_dirs.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    for at in attachments_dirs {
        notices.push(SyncNotice {
            level: NoticeLevel::Warn,
            message: format!(
                "{at}/ holds note files, but \"attachments\" is where attachment files live, so they're \
                 ignored - move them to a folder with another name"
            ),
        });
    }

    // A Syncthing conflict copy is never a note file: say so, so that it
    // gets merged by hand and deleted.
    conflict_copies.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    for file in conflict_copies {
        notices.push(SyncNotice {
            level: NoticeLevel::Warn,
            message: format!(
                "{file} is a Syncthing conflict copy, so it is not synced - merge what you want from it into the \
                 note and delete it"
            ),
        });
    }

    let mut untracked: Vec<UntrackedNote> = Vec::new();
    for file in untracked_files(files, &state.notes) {
        let text = read_text(&target_dir.join(&file))?.unwrap_or_default();
        let envelope = split_frontmatter(&text, split_options(title_mode));
        untracked.push(UntrackedNote {
            note_id: read_note_id(&envelope.frontmatter),
            note_title: read_note_title(&envelope.frontmatter),
            file,
            local_text: envelope.body,
        });
    }
    // The edited copy pull kept of a note someone stopped sharing is not a
    // note of this account: it is left alone (and says so), and a directory
    // that is there only for such files is no new folder.
    let unshared: HashSet<String> = unshared_note_ids(&state.extra).into_iter().collect();
    let mut dirs_on_disk = dirs_on_disk;
    untracked.retain(|u| {
        let kept = u
            .note_id
            .as_ref()
            .is_some_and(|id| unshared.contains(id) && !state.notes.contains_key(id));
        if kept {
            notices.push(SyncNotice {
                level: NoticeLevel::Warn,
                message: format!(
                    "{} is your edited copy of a note that is no longer shared with you, so it is not synced - \
                     delete it, or remove its {} line to make it a note of your own",
                    u.file,
                    crate::md::frontmatter::NOTE_ID_KEY
                ),
            });
            let mut dir = note_dir_of(&u.file);
            while !dir.is_empty() && !dir_index.contains_key(&dir) {
                dirs_on_disk.remove(&dir);
                dir = note_dir_of(&dir);
            }
        }
        !kept
    });
    let recorded_titles: HashMap<String, String> = untracked
        .iter()
        .filter_map(|u| u.note_title.clone().map(|t| (u.file.clone(), t)))
        .collect();

    let mut update_candidates: Vec<PushCandidate> = Vec::new();
    let mut missing_candidates: Vec<(String, NoteEntry)> = Vec::new();
    let mut emptied: Vec<(String, NoteEntry)> = Vec::new();

    for (record_name, entry) in &state.notes {
        let (local_state, frontmatter, local_text) = match read_local_note(target_dir, entry, record_name, title_mode)?
        {
            LocalNote::Missing => {
                missing_candidates.push((record_name.clone(), entry.clone()));
                continue;
            }
            LocalNote::Present {
                state,
                frontmatter,
                body,
            } => (state, frontmatter, body),
        };
        let requested_title = if filename_as_title {
            // Removing the title key asks for the title the file name spells;
            // YAML too broken to read says nothing about the key either way.
            let readable = frontmatter_readable(&frontmatter);
            if !readable && entry.frontmatter_title.is_some() {
                notices.push(SyncNotice {
                    level: NoticeLevel::Warn,
                    message: format!(
                        "{}: the frontmatter isn't valid YAML, so {NOTE_TITLE_KEY} can't be read - the note's \
                         title is left as it is",
                        entry.file
                    ),
                });
            }
            read_note_title(&frontmatter).or_else(|| {
                (readable && entry.frontmatter_title.is_some()).then(|| title_from_note_file_name(&entry.file))
            })
        } else {
            None
        };
        let title_only = local_state == LocalFileState::Clean;
        if title_only && (requested_title.is_none() || requested_title == entry.frontmatter_title) {
            continue;
        }
        let shared_refusal = shared_note_write_refusal(&state, entry);
        if let Some(r) = shared_refusal
            && !(title_only && entry.frontmatter_title.is_none())
        {
            entries.push(
                PlanEntry::refused(PlanEntryKind::Update, entry.file.clone(), Refusal::UpdateSharedNote(r)).into(),
            );
            continue;
        }
        if has_conflict_markers(&local_text) {
            entries.push(
                PlanEntry::refused(
                    PlanEntryKind::Update,
                    entry.file.clone(),
                    Refusal::UpdateConflictMarkers,
                )
                .into(),
            );
            continue;
        }
        if local_text.is_empty() && title_mode != TitleMode::Filename {
            // Notes discards a note left empty: so does emptying its file.
            emptied.push((record_name.clone(), entry.clone()));
            continue;
        }
        if has_unknown_content_marker(&local_text) {
            entries.push(
                PlanEntry::refused(
                    PlanEntryKind::Update,
                    entry.file.clone(),
                    Refusal::UpdateUnknownContent {
                        file: entry.file.clone(),
                    },
                )
                .into(),
            );
            continue;
        }
        update_candidates.push(PushCandidate {
            record_name: record_name.clone(),
            entry: entry.clone(),
            local_text,
            frontmatter,
            requested_title,
            title_only,
        });
    }

    // --- local-move pairing
    let mut move_pairs: Vec<(String, NoteEntry, String)> = Vec::new();
    let mut claimed_by_move: HashSet<String> = HashSet::new();
    let mut refused_by_id_claim: HashSet<String> = HashSet::new();
    let mut ambiguous_record_names: HashSet<String> = HashSet::new();
    {
        let missing: IndexMap<&str, &NoteEntry> = missing_candidates.iter().map(|(rn, e)| (rn.as_str(), e)).collect();
        let files: Vec<UntrackedFile> = untracked
            .iter()
            .map(|u| UntrackedFile {
                file: u.file.clone(),
                note_id: u.note_id.clone(),
            })
            .collect();
        let resolution = resolve_note_ids(&files, state.notes.keys().map(String::as_str), &|rn| {
            !missing.contains_key(rn)
        });
        for mv in &resolution.moves {
            if let Some(entry) = missing.get(mv.record_name.as_str()) {
                move_pairs.push((mv.record_name.clone(), (*entry).clone(), mv.file.clone()));
                claimed_by_move.insert(mv.file.clone());
            }
        }
        for claim in &resolution.ambiguous {
            let tracked_file = state.notes.get(&claim.record_name).map(|e| e.file.clone());
            ambiguous_record_names.insert(claim.record_name.clone());
            for file in &claim.files {
                refused_by_id_claim.insert(file.clone());
                entries.push(
                    PlanEntry::refused(
                        PlanEntryKind::Create,
                        file.clone(),
                        Refusal::AmbiguousNoteId {
                            other_count: claim.files.len() - 1,
                            others: claim.files.iter().filter(|o| *o != file).cloned().collect(),
                            tracked_file: tracked_file.clone(),
                        },
                    )
                    .into(),
                );
            }
        }
        for file in &resolution.stale_ids {
            notices.push(SyncNotice {
                level: NoticeLevel::Warn,
                message: format!(
                    "{file} carries an {} for a note this clone doesn't track - pushing it as a new note",
                    crate::md::frontmatter::NOTE_ID_KEY
                ),
            });
        }
    }
    {
        let paired = |pairs: &Vec<(String, NoteEntry, String)>, rn: &str| pairs.iter().any(|(p, _, _)| p == rn);
        let pairable: Vec<(String, NoteEntry)> = missing_candidates
            .iter()
            .filter(|(rn, _)| !paired(&move_pairs, rn))
            .cloned()
            .collect();
        for (record_name, entry) in &pairable {
            let Some(base) = read_base_copy(target_dir, record_name)? else {
                continue;
            };
            if let Some(found) = untracked.iter().find(|u| {
                !claimed_by_move.contains(&u.file) && !refused_by_id_claim.contains(&u.file) && u.local_text == base
            }) {
                move_pairs.push((record_name.clone(), entry.clone(), found.file.clone()));
                claimed_by_move.insert(found.file.clone());
            }
        }
        let unpaired: Vec<(String, NoteEntry)> = pairable
            .into_iter()
            .filter(|(rn, _)| !paired(&move_pairs, rn))
            .collect();
        for (record_name, entry) in &unpaired {
            let base_name = posix::basename(&entry.file);
            let files: Vec<&UntrackedNote> = untracked
                .iter()
                .filter(|u| {
                    !claimed_by_move.contains(&u.file)
                        && !refused_by_id_claim.contains(&u.file)
                        && posix::basename(&u.file) == base_name
                        // A file carrying another tracked note's id is that
                        // note's copy, whatever it is called.
                        && !u
                            .note_id
                            .as_deref()
                            .is_some_and(|id| id != record_name && state.notes.contains_key(id))
                })
                .collect();
            let rivals = unpaired
                .iter()
                .filter(|(_, o)| posix::basename(&o.file) == base_name)
                .count();
            if files.len() == 1 && rivals == 1 {
                let file = files[0].file.clone();
                move_pairs.push((record_name.clone(), entry.clone(), file.clone()));
                claimed_by_move.insert(file);
            }
        }
    }
    let mut delete_candidates: Vec<(String, NoteEntry)> = Vec::new();
    let missing = missing_candidates.iter().filter(|(record_name, _)| {
        !move_pairs.iter().any(|(p, _, _)| p == record_name) && !ambiguous_record_names.contains(record_name)
    });
    // A file gone and a file emptied both ask for the note's deletion, and
    // neither can delete a note someone else shares.
    for (record_name, entry) in missing.chain(&emptied) {
        if entry.shared_zone_owner.is_some() {
            entries.push(
                PlanEntry::refused(
                    PlanEntryKind::Delete,
                    entry.file.clone(),
                    Refusal::DeleteSharedNote {
                        file: entry.file.clone(),
                    },
                )
                .into(),
            );
            continue;
        }
        delete_candidates.push((record_name.clone(), entry.clone()));
    }

    // --- folder directories renamed or deleted here
    let (mut folder_renames, mut folder_deletes) = plan_folder_dir_changes(
        &dir_index,
        &dirs_on_disk,
        &state.notes,
        &move_pairs,
        &untracked.iter().map(|u| note_dir_of(&u.file)).collect(),
    );
    // A renamed directory (and everything under it) answers for its folder.
    let mut dir_index = dir_index;
    for rename in &folder_renames {
        let aliases: Vec<(String, StateDirInfo)> = dir_index
            .iter()
            .filter_map(|(dir, info)| {
                let rest = if *dir == rename.from {
                    Some("")
                } else {
                    dir.strip_prefix(&format!("{}/", rename.from))
                        .map(|_| &dir[rename.from.len()..])
                }?;
                Some((format!("{}{rest}", rename.to), info.clone()))
            })
            .collect();
        dir_index.extend(aliases);
    }

    // --- folders the account doesn't have yet: every new directory, empty
    // or not, as a folder made in Notes
    let wanted: Vec<String> = move_pairs
        .iter()
        .map(|(_, _, to)| note_dir_of(to))
        .chain(untracked.iter().map(|u| note_dir_of(&u.file)))
        .chain(dirs_on_disk.iter().cloned())
        .collect();
    let mut folder_plan = plan_folder_creates(wanted.iter().map(String::as_str), &dir_index, &mut rt::random_uuid);
    let folder_refusals: HashMap<String, super::plan::FolderRefusal> = folder_plan
        .refusals
        .iter()
        .map(|r| (r.dir_path.clone(), r.reason.clone()))
        .collect();
    let resolve_dir = |dir: &str| -> Option<StateDirInfo> {
        // Every note lives in a folder: one at the top level of the vault
        // goes in the default one, where Notes puts a note made outside any.
        if dir.is_empty() {
            return Some(StateDirInfo::Folder {
                folder_record_name: DEFAULT_FOLDER_RECORD_NAME.to_owned(),
                shared_zone_owner: None,
                permission: None,
            });
        }
        if let Some(existing) = dir_index.get(dir) {
            return Some(existing.clone());
        }
        folder_plan.dir_to_record_name.get(dir).map(|rn| StateDirInfo::Folder {
            folder_record_name: rn.clone(),
            shared_zone_owner: None,
            permission: None,
        })
    };

    let mut ready_moves: Vec<ReadyMove> = Vec::new();
    for (record_name, entry, to_file) in &move_pairs {
        let to_dir = note_dir_of(to_file);
        let dir_changed = to_dir != note_dir_of(&entry.file);
        let info = resolve_dir(&to_dir);
        let from_folder =
            resolve_dir(&note_dir_of(&entry.file)).and_then(|i| i.folder_record_name().map(str::to_owned));
        let relocated = dir_changed && info.as_ref().and_then(|i| i.folder_record_name()) != from_folder.as_deref();
        let refuse = |refusal: Refusal| -> ExecutablePlanEntry {
            let mut e = PlanEntry::refused(PlanEntryKind::Move, to_file.clone(), refusal);
            e.previous_file = Some(entry.file.clone());
            e.into()
        };
        if entry.shared_zone_owner.is_some() {
            entries.push(refuse(Refusal::MoveSharedNote {
                previous_file: entry.file.clone(),
            }));
            continue;
        }
        let Some(info) = info else {
            entries.push(refuse(Refusal::MoveIntoUnfolderableDir {
                dir: to_dir.clone(),
                folder_refusal: folder_refusals.get(&to_dir).cloned(),
            }));
            continue;
        };
        if matches!(info, StateDirInfo::SharerHome { .. }) || info.shared_zone_owner().is_some() {
            entries.push(refuse(Refusal::MoveIntoSharerArea));
            continue;
        }
        let edited = match untracked.iter().find(|u| u.file == *to_file) {
            Some(u) => read_base_copy(target_dir, record_name)?.as_deref() != Some(u.local_text.as_str()),
            None => false,
        };
        let previous_title = title_from_note_file_name(&entry.file);
        let new_title = title_expressed_by_file(to_file, &recorded_titles);
        let retitled = title_mode == TitleMode::Filename && new_title != previous_title;
        ready_moves.push(ReadyMove {
            record_name: record_name.clone(),
            entry: entry.clone(),
            to_file: to_file.clone(),
            folder_record_name: info.folder_record_name().unwrap_or_default().to_owned(),
            relocated,
            dir_changed,
            new_title: retitled.then_some(new_title),
            edited,
        });
    }

    let replica_bytes = own_replica(&mut state)?;

    let mut create_candidates: Vec<CreateCandidate> = Vec::new();
    for u in &untracked {
        if claimed_by_move.contains(&u.file) || refused_by_id_claim.contains(&u.file) {
            continue;
        }
        let file = &u.file;
        let local_text = &u.local_text;
        let dir = note_dir_of(file);
        let info = resolve_dir(&dir);
        let refuse = |refusal: Refusal| -> ExecutablePlanEntry {
            PlanEntry::refused(PlanEntryKind::Create, file.clone(), refusal).into()
        };
        // A tracked id here means that note's own file is still present:
        // this file is a copy, and a copy is a new note (the create gives it
        // its own id).
        let Some(info) = info else {
            entries.push(refuse(Refusal::CreateInUnfolderableDir {
                dir: dir.clone(),
                folder_refusal: folder_refusals.get(&dir).cloned(),
            }));
            continue;
        };
        if matches!(info, StateDirInfo::SharerHome { .. }) {
            entries.push(refuse(Refusal::CreateLooseInSharerHome));
            continue;
        }
        if info.shared_zone_owner().is_some() && info.permission() == Some("READ_ONLY") {
            entries.push(refuse(Refusal::CreateInReadOnlyShare));
            continue;
        }
        if local_text.is_empty() && title_mode != TitleMode::Filename {
            entries.push(refuse(Refusal::CreateEmptyFile));
            continue;
        }
        if has_conflict_markers(local_text) {
            entries.push(refuse(Refusal::CreateConflictMarkers));
            continue;
        }
        if has_unknown_content_marker(local_text) {
            entries.push(refuse(Refusal::CreateUnknownContent));
            continue;
        }
        if has_embed_marker(local_text) {
            entries.push(refuse(Refusal::CreateEmbedMarker));
            continue;
        }
        // A link to a file in the folder's attachments/ is a file to attach.
        let (document_text, new_attachments) = if may_add_embeds(local_text) {
            let planned = match plan_new_embeds(local_text) {
                Ok(plan) => resolve_new_attachments(
                    target_dir,
                    file,
                    info.shared_zone_owner().is_some(),
                    &TrackedAttachments::of(&state, "", file),
                    (local_text, ""),
                    &plan,
                    &replica_bytes,
                )?
                .map(|new_attachments| (plan.reconstructed_body_text, new_attachments)),
                Err(reason) => Err(reason),
            };
            match planned {
                Ok(planned) => planned,
                Err(reason) => {
                    entries.push(refuse(Refusal::CreateNewAttachment { reason }));
                    continue;
                }
            }
        } else {
            (local_text.clone(), Vec::new())
        };
        create_candidates.push(CreateCandidate {
            file: file.clone(),
            local_text: local_text.clone(),
            document_text,
            new_attachments,
            folder_record_name: info.folder_record_name().unwrap_or_default().to_owned(),
            shared_zone_owner: info.shared_zone_owner().map(str::to_owned),
            untracked_id: u.note_id.clone().filter(|id| !state.notes.contains_key(id)),
        });
    }

    let mut changes: Vec<LocalChange> = Vec::new();
    changes.extend(update_candidates.iter().map(|c| {
        let mut change = LocalChange::new(
            c.record_name.clone(),
            PlanEntryKind::Update,
            &c.entry.file,
            Some(&c.local_text),
        );
        change.version.title = c.requested_title.clone();
        change
    }));
    changes.extend(
        delete_candidates
            .iter()
            .map(|(rn, e)| LocalChange::new(rn.clone(), PlanEntryKind::Delete, &e.file, None)),
    );
    changes.extend(create_candidates.iter().map(|c| {
        LocalChange::new(
            format!("new:{}", c.file),
            PlanEntryKind::Create,
            &c.file,
            Some(&c.local_text),
        )
    }));
    changes.extend(ready_moves.iter().map(|m| {
        let text = untracked
            .iter()
            .find(|u| u.file == m.to_file)
            .map(|u| u.local_text.as_str());
        LocalChange::new(m.record_name.clone(), PlanEntryKind::Move, &m.to_file, text).from(&m.entry.file)
    }));
    changes.extend(folder_plan.folders.iter().map(|f| {
        LocalChange::new(
            format!("new:{}/", f.dir_path),
            PlanEntryKind::CreateFolder,
            &f.dir_path,
            None,
        )
    }));
    changes.extend(
        folder_renames
            .iter()
            .map(|r| LocalChange::new(r.record_name.clone(), PlanEntryKind::RenameFolder, &r.to, None).from(&r.from)),
    );
    changes.extend(
        folder_deletes
            .iter()
            .map(|(dir, rn)| LocalChange::new(rn.clone(), PlanEntryKind::DeleteFolder, dir, None)),
    );

    // --- only what was committed, as it was, goes to iCloud
    if let Some(committed) = committed {
        let (sent, left): (Vec<&LocalChange>, Vec<&LocalChange>) =
            changes.iter().partition(|c| committed.holds(&c.key, &c.version));
        let keys: HashSet<&str> = sent.iter().map(|c| c.key.as_str()).collect();
        // A note goes to iCloud with the folders it needs there.
        let needed = |dir: &str| sent.iter().any(|c| is_in_dir(&c.file, dir));
        // A folder goes once everything that was in it has.
        let emptied = |dir: &str| {
            !left
                .iter()
                .any(|c| is_in_dir(c.previous_file.as_ref().unwrap_or(&c.file), dir))
        };
        update_candidates.retain(|c| keys.contains(c.record_name.as_str()));
        delete_candidates.retain(|(rn, _)| keys.contains(rn.as_str()));
        create_candidates.retain(|c| keys.contains(format!("new:{}", c.file).as_str()));
        ready_moves.retain(|m| keys.contains(m.record_name.as_str()));
        folder_plan.folders.retain(|f| needed(&f.dir_path));
        folder_renames.retain(|r| needed(&r.to));
        folder_deletes.retain(|(dir, rn)| keys.contains(rn.as_str()) && emptied(dir));
    }

    if update_candidates.is_empty()
        && delete_candidates.is_empty()
        && create_candidates.is_empty()
        && ready_moves.is_empty()
        && folder_plan.folders.is_empty()
        && folder_renames.is_empty()
        && folder_deletes.is_empty()
    {
        // icloud-md returns before its state write here, even when settling
        // changed something: a later run re-derives it.
        return Ok(Planned::Plan(BuildPushPlanResult {
            state,
            entries,
            notices,
            remote: connected,
        }));
    }

    let remote = match (connected, connector) {
        (Some(remote), _) => remote,
        (None, Some(connector)) => resolve_folder_account(connector, target_dir, state.account.as_ref())?,
        (None, None) => {
            return Ok(Planned::Local(LocalChanges {
                changes,
                refused: entries.into_iter().map(|e| e.entry).collect(),
                notices,
                unfinished_pull: false,
                own: own_notes(&state),
            }));
        }
    };
    let db = &remote.db;

    // --- folder creates, ahead of every note write
    let folder_entries: Vec<ExecutablePlanEntry> = folder_plan
        .folders
        .iter()
        .map(|f| {
            let mut e = PlanEntry::new(PlanEntryKind::CreateFolder, f.dir_path.clone(), PlanResolution::Ready);
            e.folder_title = Some(f.title.clone());
            ExecutablePlanEntry::with(e, Action::CreateFolder(f.clone()))
        })
        .collect();
    entries.splice(0..0, folder_entries);

    // --- fresh lookup of every candidate, one per zone
    let mut lookup_groups: IndexMap<Option<String>, Vec<String>> = IndexMap::new();
    for c in &update_candidates {
        lookup_groups
            .entry(c.entry.shared_zone_owner.clone())
            .or_default()
            .push(c.record_name.clone());
    }
    for (record_name, _) in &delete_candidates {
        lookup_groups.entry(None).or_default().push(record_name.clone());
    }
    for m in &ready_moves {
        lookup_groups.entry(None).or_default().push(m.record_name.clone());
    }
    for record_name in folder_renames
        .iter()
        .map(|r| &r.record_name)
        .chain(folder_deletes.iter().map(|(_, rn)| rn))
    {
        lookup_groups.entry(None).or_default().push(record_name.clone());
    }
    for c in &create_candidates {
        if let Some(id) = &c.untracked_id {
            lookup_groups
                .entry(c.shared_zone_owner.clone())
                .or_default()
                .push(id.clone());
        }
    }
    let mut records_by_name: HashMap<String, CloudKitRecord> = HashMap::new();
    // Records iCloud answered an error for (other than "not found"): it
    // didn't say they are gone.
    let mut lookup_failures: HashMap<String, String> = HashMap::new();
    // Shared zones whose lookup answered HTTP 404: the share is gone (revoked
    // since the last pull). Their records are none, as for a note gone, and
    // the next pull settles them; nothing is created there.
    let mut gone_zones: HashSet<String> = HashSet::new();
    for (owner, names) in &lookup_groups {
        let looked_up = db.lookup_records_and_failures(&note_zone(owner.as_deref()), names);
        let (records, failures) = match (owner, looked_up) {
            (Some(owner), Err(crate::cloudkit::CkError::RequestFailed { status: Some(404), .. })) => {
                gone_zones.insert(owner.clone());
                continue;
            }
            (_, looked_up) => looked_up?,
        };
        for record in records {
            records_by_name.insert(record.record_name.clone(), record);
        }
        lookup_failures.extend(failures);
    }

    // A record iCloud answered an error for is not one it said is gone.
    let gone_or_lookup_failed = |record_name: &str, gone: Refusal| match lookup_failures.get(record_name) {
        Some(code) => Refusal::LookupFailed {
            server_error_code: code.clone(),
        },
        None => gone,
    };

    // --- folder renames, ahead of the notes moving with them
    for rename in &folder_renames {
        let mut e = PlanEntry::new(PlanEntryKind::RenameFolder, rename.to.clone(), PlanResolution::Ready);
        e.previous_file = Some(rename.from.clone());
        match records_by_name.get(&rename.record_name).filter(|r| !r.is_deleted()) {
            Some(record) => entries.push(ExecutablePlanEntry::with(
                e,
                Action::RenameFolder {
                    rename: rename.clone(),
                    record: Box::new(record.clone()),
                },
            )),
            None => entries.push(
                PlanEntry::refused(
                    PlanEntryKind::RenameFolder,
                    rename.to.clone(),
                    gone_or_lookup_failed(&rename.record_name, Refusal::FolderGoneRemotely),
                )
                .into(),
            ),
        }
    }

    // --- moves
    for m in &ready_moves {
        let refuse = |refusal: Refusal| -> ExecutablePlanEntry {
            let mut e = PlanEntry::refused(PlanEntryKind::Move, m.to_file.clone(), refusal);
            e.previous_file = Some(m.entry.file.clone());
            e.into()
        };
        let record = match records_by_name.get(&m.record_name) {
            Some(r) if !r.is_deleted() && !is_purged(r) && !is_in_trash(r) => r,
            _ => {
                entries.push(refuse(gone_or_lookup_failed(&m.record_name, Refusal::MoveGoneRemotely)));
                continue;
            }
        };
        let moved_already =
            m.relocated && moved_there_unchanged(target_dir, record, &m.folder_record_name, title_mode)?;
        if record.record_change_tag.clone().unwrap_or_default() != m.entry.record_change_tag && !moved_already {
            entries.push(refuse(Refusal::MoveChangedRemotely));
            continue;
        }
        let mut retitle = None;
        if let Some(new_title) = &m.new_title {
            match prepare_retitle(record, &m.to_file, new_title, &replica_bytes, title_mode)? {
                Ok(r) => retitle = r,
                Err(refusal) => {
                    entries.push(refuse(Refusal::MoveRetitle {
                        refusal,
                        previous_file: m.entry.file.clone(),
                    }));
                    continue;
                }
            }
        }
        let mut e = PlanEntry::new(PlanEntryKind::Move, m.to_file.clone(), PlanResolution::Ready);
        e.previous_file = Some(m.entry.file.clone());
        entries.push(ExecutablePlanEntry::with(
            e,
            Action::Move {
                record_name: m.record_name.clone(),
                entry: m.entry.clone(),
                to_file: m.to_file.clone(),
                folder_record_name: m.folder_record_name.clone(),
                relocated: m.relocated && !moved_already,
                dir_changed: m.dir_changed,
                record: Box::new(record.clone()),
                retitle,
                edit: m.edited.then_some(MoveEdit { replica: replica_bytes }),
            },
        ));
    }

    // --- deletes
    for (record_name, entry) in &delete_candidates {
        let ready = |action: Action| {
            ExecutablePlanEntry::with(
                PlanEntry::new(PlanEntryKind::Delete, entry.file.clone(), PlanResolution::Ready),
                action,
            )
        };
        let record = match records_by_name.get(record_name) {
            Some(r) if !r.is_deleted() && !is_purged(r) => r,
            // Not known to be gone: untracking it now would leave the note
            // in iCloud with nothing here to delete it by.
            None if lookup_failures.contains_key(record_name) => {
                entries.push(
                    PlanEntry::refused(
                        PlanEntryKind::Delete,
                        entry.file.clone(),
                        Refusal::DeleteLookupFailed {
                            server_error_code: lookup_failures[record_name].clone(),
                        },
                    )
                    .into(),
                );
                continue;
            }
            _ => {
                entries.push(ready(Action::DeleteAlreadyGone {
                    record_name: record_name.clone(),
                    entry: entry.clone(),
                }));
                continue;
            }
        };
        if is_in_trash(record) {
            entries.push(ready(Action::DeleteAlreadyTrashed {
                record_name: record_name.clone(),
                entry: entry.clone(),
            }));
            continue;
        }
        // Deleting the file deletes the note, as deleting it in Notes would,
        // even when another device changed it since the last pull: the trash
        // is written against the live record, and Recently Deleted keeps that
        // change. (icloud-md refuses, and its pull then writes the file back.)
        entries.push(ready(Action::Delete {
            record_name: record_name.clone(),
            entry: entry.clone(),
            record: Box::new(record.clone()),
        }));
    }

    // --- creates
    // The base copies of the leftovers removed below, once all are: every
    // untouched copy of one note reads against it.
    let mut left_of_deleted: Vec<&String> = Vec::new();
    for c in &create_candidates {
        let refuse = |refusal: Refusal| -> ExecutablePlanEntry {
            PlanEntry::refused(PlanEntryKind::Create, c.file.clone(), refusal).into()
        };
        if c.shared_zone_owner.as_ref().is_some_and(|o| gone_zones.contains(o)) {
            entries.push(refuse(Refusal::CreateInGoneShare));
            continue;
        }
        // A file carrying the id of a note iCloud has that nothing here
        // tracks is what a clone or pull killed before it recorded the note
        // left (docs/DESIGN.md, "A run that fails or is killed part way"):
        // the next pull takes it for the note, or writes the note beside it
        // when it was edited since, and the file is a copy from then on.
        // Created now, the note would be in iCloud twice.
        if let Some(id) = &c.untracked_id {
            let live = records_by_name
                .get(id)
                .is_some_and(|r| !r.is_deleted() && !is_purged(r) && !is_in_trash(r));
            let failed = lookup_failures.get(id);
            if live || failed.is_some() {
                notices.retain(|n| !n.message.starts_with(&format!("{} carries an ", c.file)));
                notices.push(SyncNotice {
                    level: NoticeLevel::Warn,
                    message: match failed {
                        Some(code) => format!(
                            "{}: iCloud answered {code} when asked for the note it carries the id of - left as it \
                             is this run",
                            c.file
                        ),
                        None => format!(
                            "{} is a note iCloud has that a pull cut short wrote and didn't record - left for the \
                             next pull to take up",
                            c.file
                        ),
                    },
                });
                continue;
            }
            // Gone from iCloud (deleted, in Recently Deleted, or never
            // there): a file a pull cut short wrote for a note deleted on
            // another device since, untouched, goes as a remote deletion's
            // does, rather than coming back as a new note.
            let text = read_text(&target_dir.join(&c.file))?.unwrap_or_default();
            if super::left_untouched(target_dir, id, &text, title_mode)? {
                notices.retain(|n| !n.message.starts_with(&format!("{} carries an ", c.file)));
                let preview = recording_suppressed();
                if !preview {
                    safe_unlink(&target_dir.join(&c.file))?;
                    left_of_deleted.push(id);
                }
                notices.push(SyncNotice {
                    level: NoticeLevel::Info,
                    message: format!(
                        "{}: deleted in iCloud before the pull that wrote it got to record it - {}",
                        c.file,
                        if preview {
                            "the next push removes it"
                        } else {
                            "removed here"
                        }
                    ),
                });
                continue;
            }
        }
        let built = build_create_payload(
            &c.file,
            &c.document_text,
            &c.new_attachments,
            title_mode,
            &recorded_titles,
            &replica_bytes,
        );
        let (payload_base64, plain_text) = match built {
            Ok(built) => built,
            Err(refusal) => {
                entries.push(refuse(refusal));
                continue;
            }
        };
        let modification_date_ms = mtime_ms(&target_dir.join(&c.file))?;
        let mut e = PlanEntry::new(PlanEntryKind::Create, c.file.clone(), PlanResolution::Ready);
        e.remark = new_attachments_remark(&c.new_attachments);
        entries.push(ExecutablePlanEntry::with(
            e,
            Action::Create {
                file: c.file.clone(),
                local_text: c.local_text.clone(),
                payload_base64,
                plain_text,
                folder_record_name: c.folder_record_name.clone(),
                shared_zone_owner: c.shared_zone_owner.clone(),
                modification_date_ms,
                new_attachments: c.new_attachments.clone(),
            },
        ));
    }
    for id in left_of_deleted {
        remove_base_copy(target_dir, id)?;
    }

    // --- updates
    for c in &update_candidates {
        let file = c.entry.file.clone();
        let refuse = |refusal: Refusal| -> ExecutablePlanEntry {
            PlanEntry::refused(PlanEntryKind::Update, file.clone(), refusal).into()
        };
        let Some(record) = records_by_name.get(&c.record_name).filter(|r| !r.is_deleted()) else {
            entries.push(refuse(gone_or_lookup_failed(
                &c.record_name,
                Refusal::UpdateGoneRemotely,
            )));
            continue;
        };

        let prev_note_snapshot = latest_version(target_dir, &record.record_name)?;
        if let Some(text) = record.fields.get("TextDataEncrypted").and_then(|f| f.value.as_str()) {
            record_version(
                target_dir,
                &VersionSnapshotInput::note(
                    &record.record_name,
                    record.record_change_tag.as_deref().unwrap_or(""),
                    text,
                ),
            )?;
        }

        // Changed remotely since the last pull: merge the remote text into the
        // local edit, and push a clean merge straight away against the live
        // record, as Notes would apply both edits.
        let mut merged: Option<RemoteMerge> = None;
        if record.record_change_tag.clone().unwrap_or_default() != c.entry.record_change_tag {
            let classified = classify_note_record(record, &ClassifyOptions { title_mode });
            let decoded = match &classified {
                NoteDecodeResult::Ok(d) if d.embed_slots.is_empty() => d,
                _ => {
                    entries.push(refuse(Refusal::UpdateChangedRemotelyUnmergeable));
                    continue;
                }
            };
            let recorded_title = crate::md::filename::title_needing_frontmatter(&decoded.title_line, title_mode);
            let tracks_embeds = state
                .attachments
                .as_ref()
                .is_some_and(|a| a.values().any(|e| e.note_record_name == record.record_name))
                || state
                    .table_attachments
                    .as_ref()
                    .is_some_and(|t| t.values().any(|e| e.note_record_name == record.record_name));
            if !remote_body_matches_base(
                target_dir,
                record,
                &c.entry,
                decoded,
                &decoded.markdown_text,
                recorded_title.as_deref(),
                title_mode,
                prev_note_snapshot.as_ref(),
                tracks_embeds,
            )? {
                let remote_text = decoded.markdown_text.clone();
                let remote_title = decoded.title_line.clone();
                let remote_tag = record
                    .record_change_tag
                    .clone()
                    .unwrap_or_else(|| c.entry.record_change_tag.clone());
                let mut merge = merge_remote_change(
                    target_dir,
                    &c.record_name,
                    &c.frontmatter,
                    &c.local_text,
                    &remote_text,
                    &remote_tag,
                )?;
                // A title a file name can carry (one that can't stays where the
                // next pull puts it).
                if crate::md::filename::title_needing_frontmatter(&remote_title, title_mode).is_none()
                    && title_mode == TitleMode::Filename
                {
                    merge.remote_title = Some(remote_title);
                }
                if merge.has_conflict {
                    entries.push(ExecutablePlanEntry::with(
                        PlanEntry::refused(PlanEntryKind::Update, file.clone(), Refusal::MergedWithConflicts),
                        Action::WriteMerge {
                            record_name: c.record_name.clone(),
                            entry: c.entry.clone(),
                            merged: merge,
                        },
                    ));
                    continue;
                }
                merged = Some(merge);
            }
        }
        let local_text = merged.as_ref().map_or(c.local_text.as_str(), |m| m.text.as_str());

        if c.title_only {
            let classified = classify_note_record(record, &ClassifyOptions { title_mode });
            if let NoteDecodeResult::Ok(d) = &classified
                && requested_retitle(d, c.requested_title.as_deref()).is_none()
            {
                let mut entry = c.entry.clone();
                entry.frontmatter_title = c.requested_title.clone();
                state.notes.insert(c.record_name.clone(), entry);
                planning_mutated_state = true;
                continue;
            }
            if let Some(r) = shared_note_write_refusal(&state, &c.entry) {
                entries.push(refuse(Refusal::TitleOnlySharedNote(r)));
                continue;
            }
        }

        let modification_date_ms = mtime_ms(&target_dir.join(&c.entry.file))?;
        let zone = note_zone(c.entry.shared_zone_owner.as_deref());
        let tracked = TrackedAttachments::of(&state, &c.record_name, &c.entry.file);
        let prepared = prepare_update(
            db,
            &zone,
            target_dir,
            record,
            &c.entry,
            local_text,
            &tracked,
            &replica_bytes,
            modification_date_ms,
            title_mode,
            c.requested_title.as_deref(),
            merged.as_ref().map(|m| m.remote_text.as_str()),
        )?;
        let prepared = match prepared {
            Ok(p) => p,
            Err(refusal) => {
                let refused = PlanEntry::refused(PlanEntryKind::Update, file.clone(), Refusal::UpdatePrepare(refusal));
                // The remote change still lands in the file.
                entries.push(match merged {
                    Some(merged) => ExecutablePlanEntry::with(
                        refused,
                        Action::WriteMerge {
                            record_name: c.record_name.clone(),
                            entry: c.entry.clone(),
                            merged,
                        },
                    ),
                    None => refused.into(),
                });
                continue;
            }
        };
        if prepared.updates.is_empty() {
            entries.push(ExecutablePlanEntry::with(
                PlanEntry::new(PlanEntryKind::Update, file.clone(), PlanResolution::Noop),
                Action::Rebase {
                    record_name: c.record_name.clone(),
                    file: file.clone(),
                    local_text: local_text.to_owned(),
                    merged,
                },
            ));
            continue;
        }
        let mut e = PlanEntry::new(PlanEntryKind::Update, file.clone(), PlanResolution::Ready);
        e.remark = join_remarks([
            prepared.retitled_to.as_deref().map(retitle_remark),
            new_attachments_remark(&prepared.new_attachments),
            removed_attachments_remark(&prepared.removed_attachments),
        ]);
        entries.push(ExecutablePlanEntry::with(
            e,
            Action::Update {
                record_name: c.record_name.clone(),
                entry: c.entry.clone(),
                zone,
                updates: prepared.updates,
                note_text_updated: prepared.note_text_updated,
                local_text: local_text.to_owned(),
                requested_title: c.requested_title.clone(),
                modification_date_ms,
                merged,
                new_attachments: prepared.new_attachments,
                removed_attachments: prepared.removed_attachments,
            },
        ));
    }

    // --- folders deleted here, once their notes are gone. Not one still
    // holding a note or folder this vault doesn't track: deleting it would
    // orphan that. Another device may have put one there since the last
    // pull, and pull never tracks locked or unreadable notes, so a folder of
    // only those looks empty here. (One walk of the whole private zone, only
    // when deleting.)
    let mut kept_folders: HashSet<String> = HashSet::new();
    let mut unsyncable_in: HashMap<String, usize> = HashMap::new();
    let mut left_behind: HashMap<String, Vec<String>> = HashMap::new();
    if !folder_deletes.is_empty() {
        match state.sync_token.as_deref() {
            Some(_) => {
                let zone = db.fetch_all_note_records(None, &mut |_| {})?;
                // Only what this vault doesn't track: tracked notes there are
                // being trashed or moved by this push.
                (kept_folders, unsyncable_in) =
                    untracked_in_folders(&zone.records, &state.notes, state.folders.as_ref(), title_mode);
                for record in zone.records.iter().filter(|r| !r.is_deleted()) {
                    if let Some((parent, _)) = stale_parent(record) {
                        left_behind
                            .entry(parent.to_owned())
                            .or_default()
                            .push(record.record_name.clone());
                    }
                }
            }
            None => kept_folders.extend(folder_deletes.iter().map(|(_, rn)| rn.clone())),
        }
    }
    for (dir, record_name) in &folder_deletes {
        if kept_folders.contains(record_name) {
            entries.push(
                PlanEntry::refused(PlanEntryKind::DeleteFolder, dir.clone(), Refusal::FolderChangedRemotely).into(),
            );
            continue;
        }
        // Untracking a folder iCloud didn't say is gone would leave it there.
        if let Some(code) = lookup_failures.get(record_name) {
            entries.push(
                PlanEntry::refused(
                    PlanEntryKind::DeleteFolder,
                    dir.clone(),
                    Refusal::LookupFailed {
                        server_error_code: code.clone(),
                    },
                )
                .into(),
            );
            continue;
        }
        if let Some(&count) = unsyncable_in.get(record_name) {
            entries.push(
                PlanEntry::refused(
                    PlanEntryKind::DeleteFolder,
                    dir.clone(),
                    Refusal::FolderHoldsUnsyncableNotes { count },
                )
                .into(),
            );
            // It stays a folder in iCloud, so it is one here again.
            if !recording_suppressed() {
                std::fs::create_dir_all(target_dir.join(dir))?;
            }
            continue;
        }
        entries.push(ExecutablePlanEntry::with(
            PlanEntry::new(PlanEntryKind::DeleteFolder, dir.clone(), PlanResolution::Ready),
            Action::DeleteFolder {
                record_name: record_name.clone(),
                dir: dir.clone(),
                record: records_by_name
                    .get(record_name)
                    .filter(|r| !r.is_deleted())
                    .map(|r| Box::new(r.clone())),
                left_behind: left_behind.remove(record_name).unwrap_or_default(),
            },
        ));
    }

    // A preview (status, push --dry-run) writes nothing; a real push writes
    // the state after executing anyway.
    if planning_mutated_state && !recording_suppressed() {
        write_clone_state(target_dir, &state)?;
    }
    Ok(Planned::Plan(BuildPushPlanResult {
        state,
        entries,
        notices,
        remote: Some(remote),
    }))
}

/// Whether iCloud has the note in `folder_record_name` already, with the
/// text it was last synced with (or the text a push cut short sent with
/// the move): a move a push cut short made (iCloud took
/// it, nothing here recorded it), or the same move made on another device.
/// Nothing is left to send for it but the edits made here.
fn moved_there_unchanged(
    target_dir: &Path,
    record: &CloudKitRecord,
    folder_record_name: &str,
    title_mode: TitleMode,
) -> Result<bool, Error> {
    let folder = reference_record_name(record.fields.get("Folder").map(|f| &f.value));
    if folder.as_deref() != Some(folder_record_name) {
        return Ok(false);
    }
    let NoteDecodeResult::Ok(decoded) = classify_note_record(record, &ClassifyOptions { title_mode }) else {
        return Ok(false);
    };
    if !decoded.embed_slots.is_empty() {
        return Ok(false);
    }
    let title = crate::md::filename::title_needing_frontmatter(&decoded.title_line, title_mode);
    let file_text =
        crate::md::frontmatter::compose_note_file("", &decoded.markdown_text, &record.record_name, title.as_deref());
    let body = split_frontmatter(&file_text, split_options(title_mode)).body;
    // Or with the text a push cut short sent after the move (the edit made
    // with it, which iCloud took too).
    Ok(
        read_base_copy(target_dir, &record.record_name)?.as_deref() == Some(body.as_str())
            || read_sent_copy(target_dir, &record.record_name)?.as_deref() == Some(body.as_str()),
    )
}

/// Why `local_text`, which iCloud has as `known_text`, was refused: its
/// problems in the lines of the note as it is here.
fn markdown_reason(local_text: &str, known_text: &str, refusal: &ParseRefusal) -> String {
    let problems = check::check(local_text, known_text);
    if problems.is_empty() {
        refusal.reason().to_owned()
    } else {
        check::summary(&problems)
    }
}

/// The create path's document build and verification:
/// `Ok((payloadBase64, plainText))` or the refusal.
fn build_create_payload(
    file: &str,
    local_text: &str,
    new_attachments: &[NewAttachment],
    title_mode: TitleMode,
    recorded_titles: &HashMap<String, String>,
    replica: &[u8; 16],
) -> Result<(String, String), Refusal> {
    let parsed = parse_note_markdown(local_text).map_err(|r| Refusal::CreateMarkdown {
        reason: markdown_reason(local_text, "", &r),
    })?;
    let desired = if title_mode == TitleMode::Filename {
        restore_title_paragraph_text(
            &title_paragraph_from_filename(&title_expressed_by_file(file, recorded_titles)),
            &parsed.paragraphs,
        )
    } else {
        parsed
    };
    // A thrown error anywhere below is TS's `catch (cause)`: the message is
    // the refusal reason.
    let thrown = |e: crate::doc::DocError| Refusal::CreateBuildError { message: e.to_string() };
    let mut doc = build_initial_note_document(&desired.text, replica).map_err(thrown)?;
    // Each new attachment's placeholder, in the order of their links.
    let expected_slots: Vec<EmbedSlot> = new_attachments
        .iter()
        .map(|a| EmbedSlot::Attachment(a.reference()))
        .collect();
    if !new_attachments.is_empty() {
        let placeholders = placeholder_offsets(&desired.text);
        if placeholders.len() != new_attachments.len() {
            return Err(Refusal::CreateVerificationFailed);
        }
        for (attachment, offset) in new_attachments.iter().zip(placeholders) {
            mark_attachment_placeholder(&mut doc, offset, attachment_info(&attachment.reference())).map_err(thrown)?;
        }
    }
    reconcile_note_format(&mut doc, &desired.paragraphs, replica)
        .map_err(thrown)?
        .map_err(|reason| Refusal::CreateReconcile { reason })?;
    let compressed = compress_note_document(&encode_note_document(&doc).map_err(thrown)?);
    let rebuilt = decode_note_string(&compressed).map_err(thrown)?;
    let rebuilt_text = rebuilt.string();
    let format = decode_note_format(rebuilt_text, &rebuilt.attribute_run);
    let verified = rebuilt_text == desired.text
        && format.as_ref().is_ok_and(|f| note_holds_format(f, &desired.paragraphs))
        && (new_attachments.is_empty()
            || crate::doc::embeds::embed_slots_of(&rebuilt).is_some_and(|slots| slots == expected_slots));
    if !verified {
        return Err(Refusal::CreateVerificationFailed);
    }
    Ok((js::base64_encode(&compressed), desired.text))
}

/// diff3 the remote text into the local edit, in memory.
pub fn merge_remote_change(
    target_dir: &Path,
    record_name: &str,
    frontmatter: &str,
    local_text: &str,
    remote_text: &str,
    remote_tag: &str,
) -> Result<RemoteMerge, Error> {
    let base = merge_base(target_dir, record_name, remote_text)?;
    let outcome = merge_note_versions(&base, local_text, remote_text);
    Ok(RemoteMerge {
        file_text: join_frontmatter(frontmatter, &outcome.text),
        text: outcome.text,
        remote_text: remote_text.to_owned(),
        remote_tag: remote_tag.to_owned(),
        has_conflict: outcome.has_conflict,
        planned_frontmatter: frontmatter.to_owned(),
        planned_text: local_text.to_owned(),
        remote_title: None,
    })
}

/// Writes a merge that isn't going up: the merged file, the remote tag, and
/// the remote text as the base copy unless it conflicted (so the local half
/// stays a pending edit).
pub fn apply_remote_merge(
    target_dir: &Path,
    state: &mut CloneState,
    record_name: &str,
    entry: &NoteEntry,
    merged: &RemoteMerge,
) -> Result<(), Error> {
    write_note_file(&target_dir.join(&entry.file), &merged.file_text)?;
    if !merged.has_conflict {
        write_base_copy(target_dir, record_name, &merged.remote_text)?;
    }
    let mut updated = entry.clone();
    updated.record_change_tag = merged.remote_tag.clone();
    state.notes.insert(record_name.to_owned(), updated);
    Ok(())
}

/// After a merged remote change was written to a filename-title vault's
/// file: the file takes the note's title in iCloud as its name
/// ([`RemoteMerge::remote_title`]), and tracking follows. Where it is now.
fn follow_remote_title(
    target_dir: &Path,
    state: &mut CloneState,
    record_name: &str,
    file: &str,
    merged: &RemoteMerge,
) -> Result<String, Error> {
    let Some(title) = &merged.remote_title else {
        return Ok(file.to_owned());
    };
    let mut used: HashMap<String, HashSet<String>> = HashMap::new();
    for entry in state.notes.values() {
        super::used_names_for(&mut used, &note_dir_of(&entry.file)).insert(posix::basename(&entry.file).to_owned());
    }
    let renamed = super::pull::rename_for_remote_title(target_dir, file, title, state.mode(), &mut used, true)?;
    if let Some(entry) = state.notes.get_mut(record_name) {
        entry.file = renamed.clone();
    }
    Ok(renamed)
}

/// `PreparedCandidate`.
#[derive(Debug, Clone, PartialEq)]
struct PreparedCandidate {
    pub updates: Vec<RecordUpdate>,
    note_text_updated: bool,
    retitled_to: Option<String>,
    /// Files to add as attachments along with `updates`.
    new_attachments: Vec<NewAttachment>,
    /// Attachments to remove along with `updates`.
    removed_attachments: Vec<RemovedAttachment>,
}

impl PreparedCandidate {
    fn unchanged() -> Self {
        PreparedCandidate {
            updates: Vec::new(),
            note_text_updated: false,
            retitled_to: None,
            new_attachments: Vec::new(),
            removed_attachments: Vec::new(),
        }
    }
}

/// The attachment files this vault tracks, as a note being pushed sees them.
#[derive(Debug, Default)]
struct TrackedAttachments {
    /// The note's own file attachments, each with its link path from the
    /// note's directory (what pull wrote into the note for it).
    links: HashMap<String, String>,
    /// The note's own file attachments as state tracks them.
    own: HashMap<String, AttachmentEntry>,
    /// Every tracked attachment file, of any note (vault-root-relative).
    files: HashSet<String>,
}

impl TrackedAttachments {
    fn of(state: &CloneState, record_name: &str, note_file: &str) -> Self {
        let note_dir = note_dir_of(note_file);
        let all = || state.attachments.iter().flatten();
        let own: HashMap<String, AttachmentEntry> = all()
            .filter(|(_, att)| att.note_record_name == record_name)
            .map(|(k, att)| (k.clone(), att.clone()))
            .collect();
        TrackedAttachments {
            links: own
                .iter()
                .map(|(k, att)| (k.clone(), posix::relative(&note_dir, &att.file)))
                .collect(),
            own,
            files: all().map(|(_, att)| att.file.clone()).collect(),
        }
    }
}

/// The UTF-16 offsets of the U+FFFC placeholders in `text`, in order.
fn placeholder_offsets(text: &str) -> Vec<usize> {
    text.encode_utf16()
        .enumerate()
        .filter(|(_, unit)| *unit == OBJECT_REPLACEMENT_CHARACTER as u16)
        .map(|(offset, _)| offset)
        .collect()
}

/// The content of a note this tool can't place ([`unplaced_content`]), in
/// order: each one's text and what its run says of it.
fn unplaced_texts_of(runs: &[AttributeRun], text: &str) -> Vec<(String, Option<AttachmentInfo>)> {
    let units = js::utf16(text);
    let mut offset = 0usize;
    let mut out = Vec::new();
    let ranges = unplaced_content(runs, &units);
    for run in runs {
        let range = offset..offset + run.len() as usize;
        offset = range.end;
        if ranges.contains(&range) {
            out.push((
                js::from_utf16(&units[range.start.min(units.len())..range.end.min(units.len())]),
                run.attachment_info.clone(),
            ));
        }
    }
    out
}

/// The placeholder of an attachment an edit removes from a note.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RemovedPlaceholder {
    /// UTF-16 offset in the note's text as it is before the edit.
    offset: usize,
    attachment_identifier: String,
}

/// What a new attachment's placeholder carries in the note's text.
fn attachment_info(reference: &AttachmentReference) -> AttachmentInfo {
    AttachmentInfo {
        attachment_identifier: Some(reference.attachment_identifier.clone()),
        type_uti: Some(reference.type_uti.clone()),
        ..Default::default()
    }
}

/// The tables `plan` adds and the files its new attachment links name, in
/// the order of their placeholders, each with the record names it will be
/// created under, or why one can't be added: a table, for anything in the
/// note the checker finds. A file has
/// to be in the note folder's own `attachments/` (see
/// [`resolve_new_attachment_file`]), attached to no note yet, and linked
/// the way pull writes an attachment's link, so that the link stands for
/// the attachment from then on.
fn resolve_new_attachments(
    target_dir: &Path,
    note_file: &str,
    shared: bool,
    tracked: &TrackedAttachments,
    (local_text, known_text): (&str, &str),
    plan: &EmbedRepresentation,
    replica: &[u8; 16],
) -> Result<Result<Vec<NewAttachment>, String>, Error> {
    let adds = [
        ("attachments", plan.new_links.is_empty()),
        ("tables", plan.new_tables.is_empty()),
    ];
    if let Some((what, _)) = adds.iter().find(|(_, none)| shared && !none) {
        return Ok(Err(format!(
            "{what} can't be added to a shared note from here - add them in Notes itself"
        )));
    }
    let note_dir = note_dir_of(note_file);
    let mut new_attachments: Vec<NewAttachment> = Vec::new();
    if !plan.new_tables.is_empty() {
        let problems = check::check(local_text, known_text);
        if !problems.is_empty() {
            return Ok(Err(check::summary(&problems)));
        }
    }
    for table in &plan.new_tables {
        match new_table_document(&table.grid, replica) {
            Ok(document) => new_attachments.push(NewAttachment {
                attachment_record_name: rt::random_uuid().to_uppercase(),
                slot_index: table.slot_index,
                content: NewContent::Table(document),
            }),
            Err(e) => return Ok(Err(e.to_string())),
        }
    }
    for link in &plan.new_links {
        let file = match resolve_new_attachment_file(target_dir, &note_dir, &link.href)? {
            Ok(file) => file,
            Err(reason) => return Ok(Err(reason)),
        };
        if tracked.files.contains(&file.file) {
            let whose = if tracked.links.values().any(|path| *path == file.link_path) {
                "this note"
            } else {
                "another note"
            };
            return Ok(Err(format!(
                "\"{}\" is already an attachment of {whose} - to attach the file again, copy it under another name",
                file.link_path
            )));
        }
        if new_attachments
            .iter()
            .filter_map(|a| a.file())
            .any(|f| f.file == file.file)
        {
            return Ok(Err(format!(
                "\"{}\" is linked more than once - a file is attached once",
                file.link_path
            )));
        }
        let attachment = NewAttachment {
            attachment_record_name: rt::random_uuid().to_uppercase(),
            slot_index: link.slot_index,
            content: NewContent::File(NewFile {
                media_record_name: rt::random_uuid().to_uppercase(),
                file: file.file,
                name: file.name,
                type_uti: file.type_uti.to_owned(),
            }),
        };
        let spellings = attachment_link_spellings(&attachment.reference(), &file.link_path);
        if !spellings.contains(&link.text) {
            return Ok(Err(format!(
                "the link to \"{}\" isn't written the way this tool writes an attachment's link - write it as {}",
                file.link_path, spellings[0]
            )));
        }
        new_attachments.push(attachment);
    }
    new_attachments.sort_by_key(|a| a.slot_index);
    Ok(Ok(new_attachments))
}

fn classify_for_edit(record: &CloudKitRecord, title_mode: TitleMode) -> Result<Box<DecodedNote>, String> {
    match classify_note_record(record, &ClassifyOptions { title_mode }) {
        NoteDecodeResult::Ok(d) => Ok(d),
        NoteDecodeResult::Deleted => Err("deleted".into()),
        NoteDecodeResult::Unsyncable(r) => Err(r.as_str().into()),
    }
}

/// `prepareUpdate`. `remote_text`: the note's text as iCloud has it, when
/// that is newer than its base copy.
#[allow(clippy::too_many_arguments)]
fn prepare_update<T: Transport>(
    db: &Database<T>,
    zone: &NoteZone,
    target_dir: &Path,
    record: &CloudKitRecord,
    entry: &NoteEntry,
    local_text: &str,
    tracked: &TrackedAttachments,
    replica: &[u8; 16],
    modification_date_ms: i64,
    title_mode: TitleMode,
    requested_title: Option<&str>,
    remote_text: Option<&str>,
) -> Result<Result<PreparedCandidate, PrepareRefusal>, Error> {
    let file = entry.file.clone();
    let classified = match classify_for_edit(record, title_mode) {
        Ok(c) => c,
        Err(detail) => return Ok(Err(PrepareRefusal::NoLongerEditable { detail })),
    };
    if !classified.publishable {
        return Ok(Err(PrepareRefusal::Unpublishable {
            unpublishable_reason: classified.unpublishable_reason.clone(),
            file,
        }));
    }
    // A note with embeds, or with a file or a table to add.
    if !classified.embed_slots.is_empty() || may_add_embeds(local_text) {
        return prepare_embed_candidate(
            db,
            zone,
            target_dir,
            record,
            &classified,
            entry,
            local_text,
            remote_text,
            tracked,
            replica,
            modification_date_ms,
            requested_title,
        );
    }
    let parsed = match parse_note_markdown(local_text) {
        Ok(p) => p,
        Err(r) => {
            let reason = markdown_reason(local_text, "", &r);
            return Ok(Err(PrepareRefusal::Markdown { reason }));
        }
    };
    let desired = match restore_stripped_title(&classified, parsed, requested_title) {
        Ok(d) => d,
        Err(r) => return Ok(Err(r)),
    };
    let text_update = match prepare_note_text_update(
        record,
        &classified.body_text,
        &desired,
        &classified.embed_slots,
        &[],
        &[],
        replica,
        &file,
    )? {
        Ok(t) => t,
        Err(r) => return Ok(Err(PrepareRefusal::TextUpdate(r))),
    };
    let Some(payload) = text_update else {
        return Ok(Ok(PreparedCandidate::unchanged()));
    };
    let fields = build_note_update_fields(record, &payload, &desired.text, modification_date_ms);
    Ok(Ok(PreparedCandidate {
        updates: vec![note_record_update(record, entry, fields)],
        note_text_updated: true,
        retitled_to: requested_retitle(&classified, requested_title),
        new_attachments: Vec::new(),
        removed_attachments: Vec::new(),
    }))
}

/// `prepareEmbedCandidate`.
#[allow(clippy::too_many_arguments)]
fn prepare_embed_candidate<T: Transport>(
    db: &Database<T>,
    zone: &NoteZone,
    target_dir: &Path,
    record: &CloudKitRecord,
    classified: &DecodedNote,
    entry: &NoteEntry,
    local_text: &str,
    remote_text: Option<&str>,
    tracked: &TrackedAttachments,
    replica: &[u8; 16],
    modification_date_ms: i64,
    requested_title: Option<&str>,
) -> Result<Result<PreparedCandidate, PrepareRefusal>, Error> {
    let file = entry.file.clone();
    let base_text = match remote_text {
        Some(_) => None,
        None => read_base_copy(target_dir, &record.record_name)?,
    };
    let known_text = remote_text.or(base_text.as_deref()).unwrap_or_default();
    let plan = match plan_embed_representations(local_text, &classified.embed_slots, &tracked.links, known_text) {
        Ok(p) => p,
        Err(reason) => return Ok(Err(PrepareRefusal::EmbedPlan { reason, file })),
    };
    let new_attachments = match resolve_new_attachments(
        target_dir,
        &file,
        entry.shared_zone_owner.is_some(),
        tracked,
        (local_text, known_text),
        &plan,
        replica,
    )? {
        Ok(new_attachments) => new_attachments,
        Err(reason) => return Ok(Err(PrepareRefusal::NewAttachment { reason, file })),
    };
    // The attachments whose link is gone: each one's placeholder in the
    // note's text as it is now, and what state tracks of it.
    let current_placeholders = placeholder_offsets(&classified.body_text);
    let mut removed_placeholders: Vec<RemovedPlaceholder> = Vec::new();
    let mut removed_attachments: Vec<RemovedAttachment> = Vec::new();
    for &slot in &plan.removed_slots {
        let (Some(EmbedSlot::Attachment(reference)), Some(&offset)) =
            (classified.embed_slots.get(slot), current_placeholders.get(slot))
        else {
            return Ok(Err(PrepareRefusal::TextUpdate(TextUpdateRefusal::RebuiltEmbedFailed)));
        };
        let Some(tracked_entry) = tracked.own.get(&reference.attachment_identifier) else {
            return Ok(Err(PrepareRefusal::TextUpdate(TextUpdateRefusal::RebuiltEmbedFailed)));
        };
        removed_placeholders.push(RemovedPlaceholder {
            offset,
            attachment_identifier: reference.attachment_identifier.clone(),
        });
        removed_attachments.push(RemovedAttachment {
            attachment_record_name: reference.attachment_identifier.clone(),
            file: tracked_entry.file.clone(),
            name: posix::basename(&tracked_entry.file).to_owned(),
            records: Vec::new(),
        });
    }
    if !removed_attachments.is_empty() && entry.shared_zone_owner.is_some() {
        return Ok(Err(PrepareRefusal::RemovedAttachment {
            reason: "attachments can't be removed from a shared note from here - remove them in Notes itself".into(),
            file,
        }));
    }
    // The placeholders the pushed text has to hold, in order: the note's
    // embeds that stay, as they are, and each new attachment where its link
    // is.
    let mut expected_slots: Vec<EmbedSlot> = classified
        .embed_slots
        .iter()
        .enumerate()
        .filter(|(slot, _)| !plan.removed_slots.contains(slot))
        .map(|(_, slot)| slot.clone())
        .collect();
    let mut new_slots: Vec<usize> = Vec::new();
    for attachment in &new_attachments {
        let at = attachment.slot_index.min(expected_slots.len());
        expected_slots.insert(at, EmbedSlot::Attachment(attachment.reference()));
        new_slots.push(at);
    }
    let parsed = match parse_note_markdown(&plan.reconstructed_body_text) {
        Ok(p) => p,
        Err(r) => {
            let reason = markdown_reason(local_text, known_text, &r);
            return Ok(Err(PrepareRefusal::Markdown { reason }));
        }
    };
    let desired = match restore_stripped_title(classified, parsed, requested_title) {
        Ok(d) => d,
        Err(r) => return Ok(Err(r)),
    };

    // One lookup: the tables to edit, and the records of the attachments to
    // remove (their change tags go with the removal).
    let mut names: Vec<String> = plan
        .tables
        .iter()
        .map(|t| t.reference.attachment_identifier.clone())
        .collect();
    for removed in &removed_attachments {
        names.push(removed.attachment_record_name.clone());
        if let Some(tracked_entry) = tracked.own.get(&removed.attachment_record_name)
            && !tracked_entry.media_record_name.is_empty()
        {
            names.push(tracked_entry.media_record_name.clone());
        }
    }
    let attachment_records = if names.is_empty() {
        Vec::new()
    } else {
        let (records, failures) = db.lookup_records_and_failures(zone, &names)?;
        // Not known to be gone: neither skipped as removed already, nor
        // reported as a table that no longer exists.
        if let Some((_, code)) = failures.first() {
            return Ok(Err(PrepareRefusal::LookupFailed {
                server_error_code: code.clone(),
            }));
        }
        records
    };
    for removed in &mut removed_attachments {
        let media = tracked
            .own
            .get(&removed.attachment_record_name)
            .map(|tracked_entry| tracked_entry.media_record_name.as_str())
            .unwrap_or_default();
        for (record_name, record_type) in [
            (removed.attachment_record_name.as_str(), "Attachment"),
            (media, "Media"),
        ] {
            // Gone or deleted already (another device removed it too):
            // nothing to send for it.
            let Some(found) = attachment_records
                .iter()
                .rev()
                .find(|r| r.record_name == record_name)
                .filter(|r| !is_deleted(r))
            else {
                continue;
            };
            let names_another_note = record_type == "Attachment"
                && found
                    .fields
                    .get("Note")
                    .and_then(|f| f.value.get("recordName"))
                    .and_then(|v| v.as_str())
                    .is_some_and(|note| note != record.record_name);
            if found.record_type != record_type || names_another_note {
                return Ok(Err(PrepareRefusal::RemovedAttachment {
                    reason: format!(
                        "the attachment \"{}\" can't be removed from here: its record in iCloud is not this note's \
                         file attachment - run \"pull\" first, or put the link back as it was",
                        removed.name
                    ),
                    file,
                }));
            }
            removed.records.push(RemovedRecord {
                record_name: found.record_name.clone(),
                record_type: record_type.to_owned(),
                record_change_tag: found.record_change_tag.clone().unwrap_or_default(),
                parent_record_name: found.parent_record_name.clone(),
            });
        }
    }
    for attachment in &attachment_records {
        if attachment.is_deleted() {
            continue;
        }
        if let Some(value) = attachment
            .fields
            .get("MergeableDataEncrypted")
            .and_then(|f| f.value.as_str())
        {
            record_version(
                target_dir,
                &VersionSnapshotInput::table(
                    &attachment.record_name,
                    attachment.record_change_tag.as_deref().unwrap_or(""),
                    value,
                    &record.record_name,
                ),
            )?;
        }
    }

    let mut updates: Vec<RecordUpdate> = Vec::new();
    for table in &plan.tables {
        let Some(attachment) = attachment_records
            .iter()
            .rev()
            .find(|r| r.record_name == table.reference.attachment_identifier)
            .filter(|r| !r.is_deleted())
        else {
            return Ok(Err(PrepareRefusal::TableGoneRemotely));
        };
        let result = match prepare_table_attachment_update(attachment, &table.block.grid, replica) {
            Ok(r) => r,
            Err(reason) => return Ok(Err(PrepareRefusal::TableUpdate { reason, file })),
        };
        if result.changed {
            let mut fields = UpdateFields::new();
            fields.insert(
                "MergeableDataEncrypted".into(),
                UpdateFieldValue::new(result.mergeable_data_base64.into()),
            );
            updates.push(RecordUpdate {
                record_name: attachment.record_name.clone(),
                record_type: "Attachment".into(),
                record_change_tag: attachment.record_change_tag.clone().unwrap_or_default(),
                fields,
                parent_record_name: attachment.parent_record_name.clone(),
            });
        }
    }

    let retitled_to = requested_retitle(classified, requested_title);
    let mut note_text_updated = false;
    if plan.reconstructed_body_text != classified.markdown_text || retitled_to.is_some() {
        let text_update = match prepare_note_text_update(
            record,
            &classified.body_text,
            &desired,
            &expected_slots,
            &new_slots,
            &removed_placeholders,
            replica,
            &file,
        )? {
            Ok(t) => t,
            Err(r) => return Ok(Err(PrepareRefusal::TextUpdate(r))),
        };
        if let Some(payload) = text_update {
            let fields = build_note_update_fields(record, &payload, &desired.text, modification_date_ms);
            updates.insert(0, note_record_update(record, entry, fields));
            note_text_updated = true;
        }
    }
    if !(new_attachments.is_empty() && removed_attachments.is_empty()) && !note_text_updated {
        // A placeholder added or removed always changes the text.
        return Ok(Err(PrepareRefusal::TextUpdate(TextUpdateRefusal::RebuiltEmbedFailed)));
    }
    if updates.is_empty() {
        return Ok(Ok(PreparedCandidate::unchanged()));
    }
    Ok(Ok(PreparedCandidate {
        updates,
        note_text_updated,
        retitled_to,
        new_attachments,
        removed_attachments,
    }))
}

/// `prepareRetitle`: the note-text payload carrying a renamed file's new
/// title (`Ok(None)`: the title doesn't actually change).
pub fn prepare_retitle(
    record: &CloudKitRecord,
    to_file: &str,
    new_title: &str,
    replica: &[u8; 16],
    title_mode: TitleMode,
) -> Result<Result<Option<Retitle>, RetitleRefusal>, Error> {
    let classified = match classify_for_edit(record, title_mode) {
        Ok(c) => c,
        Err(detail) => return Ok(Err(RetitleRefusal::NoLongerEditable { detail })),
    };
    if !classified.publishable {
        return Ok(Err(RetitleRefusal::Unpublishable {
            unpublishable_reason: classified.unpublishable_reason.clone(),
        }));
    }
    let format = match (&classified.format, classified.title_stripped) {
        (Some(format), true) => format,
        _ => return Ok(Err(RetitleRefusal::TitleHasEmbed)),
    };
    let (title, body) = match format.split_first() {
        Some((title, body)) => (Some(title), body),
        None => (None, &[][..]),
    };
    if let Some(title) = title
        && (title.text == new_title || carried_title_spelling(&title.text) == new_title)
    {
        return Ok(Ok(None));
    }
    let desired = restore_title_paragraph_text(&title_paragraph_from_filename(new_title), body);
    match prepare_note_text_update(
        record,
        &classified.body_text,
        &desired,
        &classified.embed_slots,
        &[],
        &[],
        replica,
        to_file,
    )? {
        Err(r) => Ok(Err(RetitleRefusal::TextUpdate(r))),
        Ok(None) => Ok(Ok(None)),
        Ok(Some(payload_base64)) => Ok(Ok(Some(Retitle {
            payload_base64,
            plain_text: desired.text,
        }))),
    }
}

/// `restoreStrippedTitle`: put the live title paragraph (or the one an
/// `apple-note-title` asks for) back in front of a body-only parse, every
/// paragraph the edit left alone as the note has it
/// ([`DecodedNote::keep_untouched`]).
pub fn restore_stripped_title(
    classified: &DecodedNote,
    parsed: NoteText,
    requested_title: Option<&str>,
) -> Result<NoteText, PrepareRefusal> {
    let parsed = classified.keep_untouched(classified.with_unwritten_lines(parsed));
    if !classified.title_stripped {
        // The title the frontmatter carries as it is: no retitle asked for.
        if requested_title.is_some_and(|title| title != classified.title_line) {
            return Err(PrepareRefusal::TitleHasEmbedCannotRetitle);
        }
        return Ok(parsed);
    }
    let Some(current) = classified.format.as_ref().and_then(|f| f.first()) else {
        return Err(PrepareRefusal::NoTitleParagraph);
    };
    let title: FormatParagraph = match requested_retitle(classified, requested_title) {
        Some(retitle) => title_paragraph_from_filename(&retitle),
        None => current.clone(),
    };
    Ok(restore_title_paragraph_text(&title, &parsed.paragraphs))
}

fn note_record_update(record: &CloudKitRecord, entry: &NoteEntry, fields: UpdateFields) -> RecordUpdate {
    RecordUpdate {
        record_name: record.record_name.clone(),
        record_type: "Note".into(),
        // The live record's: after merging a remote change it is newer than
        // the tracked one.
        record_change_tag: record
            .record_change_tag
            .clone()
            .unwrap_or_else(|| entry.record_change_tag.clone()),
        fields,
        parent_record_name: if entry.shared_zone_owner.is_none() {
            record.parent_record_name.clone()
        } else {
            None
        },
    }
}

/// `prepareNoteTextUpdate`: `Ok(Ok(Some(payload)))`, `Ok(Ok(None))` for
/// "unchanged", or the refusal. `file` is the entry's file as the caller
/// sees it (the move target for a retitle).
///
/// `expected_slots` are the embeds `desired.text` holds a placeholder for,
/// in order; those at the indexes in `new_slots` (ascending) are new
/// attachments, whose placeholders the note doesn't have yet. The text is
/// edited as if they weren't there, so that edit may neither add nor remove
/// a placeholder, and each is then inserted at its place carrying its
/// attachment: the placeholders the note has keep their characters, and
/// the rebuilt document must decode to exactly `expected_slots`.
///
/// `removed` are the placeholders of the attachments the edit removes
/// (ascending offsets in `current_body_text`). Each is deleted first, by
/// itself, and the text edit is then made against what is left under the
/// same rule, so no other placeholder can be taken for a removed one.
#[allow(clippy::too_many_arguments)]
fn prepare_note_text_update(
    record: &CloudKitRecord,
    current_body_text: &str,
    desired: &NoteText,
    expected_slots: &[EmbedSlot],
    new_slots: &[usize],
    removed: &[RemovedPlaceholder],
    replica: &[u8; 16],
    file: &str,
) -> Result<Result<Option<String>, TextUpdateRefusal>, Error> {
    let Some(text_b64) = record.fields.get("TextDataEncrypted").and_then(|f| f.value.as_str()) else {
        return Ok(Err(TextUpdateRefusal::NoTextData));
    };
    let Ok(raw) = decompress_note_document(&js::base64_decode(text_b64)) else {
        return Ok(Err(TextUpdateRefusal::NoTextData));
    };
    if !note_document_round_trips(&raw) {
        return Ok(Err(TextUpdateRefusal::NotRoundTrip));
    }
    let placeholders = placeholder_offsets(&desired.text);
    if !new_slots.is_empty() && placeholders.len() != expected_slots.len() {
        return Ok(Err(TextUpdateRefusal::RebuiltEmbedFailed));
    }
    // The text before the new attachments' placeholders go in.
    let edited_text: String = if new_slots.is_empty() {
        desired.text.clone()
    } else {
        let skipped: HashSet<usize> = new_slots
            .iter()
            .filter_map(|&slot| placeholders.get(slot).copied())
            .collect();
        let units: Vec<u16> = desired
            .text
            .encode_utf16()
            .enumerate()
            .filter(|(offset, _)| !skipped.contains(offset))
            .map(|(_, unit)| unit)
            .collect();
        js::from_utf16(&units)
    };
    // The note's text once the removed attachments' placeholders are out.
    let remaining_text: String = if removed.is_empty() {
        current_body_text.to_owned()
    } else {
        let units: Vec<u16> = current_body_text
            .encode_utf16()
            .enumerate()
            .filter(|(offset, _)| !removed.iter().any(|r| r.offset == *offset))
            .map(|(_, unit)| unit)
            .collect();
        js::from_utf16(&units)
    };
    let splices = compute_splices(&remaining_text, &edited_text);
    let touches_placeholder = splices.iter().any(|splice| {
        js::slice16(&remaining_text, splice.start, splice.start + splice.delete_length)
            .contains(OBJECT_REPLACEMENT_CHARACTER)
            || splice.insert_text.contains(OBJECT_REPLACEMENT_CHARACTER)
    });
    if touches_placeholder {
        return Ok(Err(TextUpdateRefusal::TouchesEmbed { file: file.to_owned() }));
    }

    let exception = |e: crate::doc::DocError| TextUpdateRefusal::Exception { message: e.to_string() };
    let mut doc = match parse_note_document(&raw) {
        Ok(doc) => doc,
        Err(e) => return Ok(Err(exception(e))),
    };
    if doc.text != current_body_text {
        return Ok(Err(TextUpdateRefusal::DecoderDisagreement));
    }
    let edit_options = ApplyTextEditOptions { replica_id: *replica };
    // Last first: the offsets before a deleted one stay as they are.
    for placeholder in removed.iter().rev() {
        if let Err(e) = delete_attachment_placeholder(
            &mut doc,
            placeholder.offset,
            &placeholder.attachment_identifier,
            &edit_options,
        ) {
            return Ok(Err(exception(e)));
        }
    }
    if doc.text != remaining_text {
        return Ok(Err(TextUpdateRefusal::RebuiltDecodeFailed));
    }
    // Text carrying an embed this tool can't place stays exactly as it is:
    // no splice deletes any of it or inserts inside it.
    let unplaced = unplaced_texts_of(&doc.attribute_runs, &doc.text);
    let unplaced_ranges = unplaced_content(&doc.attribute_runs, &js::utf16(&remaining_text));
    let touches_unplaced = splices.iter().any(|splice| {
        let end = splice.start + splice.delete_length;
        unplaced_ranges.iter().any(|range| {
            (splice.start < range.end && end > range.start)
                || (!splice.insert_text.is_empty() && splice.start > range.start && splice.start < range.end)
        })
    });
    if touches_unplaced {
        return Ok(Err(TextUpdateRefusal::TouchesUnplacedContent { file: file.to_owned() }));
    }
    let mut text_changed = match apply_text_edit(&mut doc, &edited_text, &edit_options) {
        Ok(changed) => changed || !removed.is_empty(),
        Err(e) => return Ok(Err(exception(e))),
    };
    for &slot in new_slots {
        let (Some(EmbedSlot::Attachment(reference)), Some(&offset)) =
            (expected_slots.get(slot), placeholders.get(slot))
        else {
            return Ok(Err(TextUpdateRefusal::RebuiltEmbedFailed));
        };
        if let Err(e) = insert_attachment_placeholder(&mut doc, offset, attachment_info(reference), &edit_options) {
            return Ok(Err(exception(e)));
        }
        text_changed = true;
    }
    if doc.text != desired.text {
        return Ok(Err(TextUpdateRefusal::RebuiltDecodeFailed));
    }
    let format_changed = match reconcile_edited_note_format(&mut doc, &desired.paragraphs, replica, text_changed) {
        Ok(Ok(changed)) => changed,
        Err(e) => return Ok(Err(exception(e))),
        Ok(Err(reason)) => {
            return Ok(Err(TextUpdateRefusal::Reconcile {
                reason,
                file: file.to_owned(),
            }));
        }
    };
    if !text_changed && !format_changed {
        return Ok(Ok(None));
    }
    if let Err(e) = validate_document_invariants(&doc) {
        return Ok(Err(exception(e)));
    }
    let raw = match encode_note_document(&doc) {
        Ok(raw) => raw,
        Err(e) => return Ok(Err(exception(e))),
    };
    let compressed = compress_note_document(&raw);
    let rebuilt = match decode_note_string(&compressed) {
        Ok(s) => s,
        Err(e) => return Ok(Err(exception(e))),
    };
    if rebuilt.string() != desired.text {
        return Ok(Err(TextUpdateRefusal::RebuiltDecodeFailed));
    }
    match embed_slots_of(&rebuilt) {
        Some(slots) if slots == expected_slots => {}
        _ => return Ok(Err(TextUpdateRefusal::RebuiltEmbedFailed)),
    }
    if unplaced_texts_of(&rebuilt.attribute_run, rebuilt.string()) != unplaced {
        return Ok(Err(TextUpdateRefusal::RebuiltEmbedFailed));
    }
    match decode_note_format(rebuilt.string(), &rebuilt.attribute_run) {
        Ok(format) if note_holds_format(&format, &desired.paragraphs) => {}
        _ => return Ok(Err(TextUpdateRefusal::RebuiltFormatFailed)),
    }
    Ok(Ok(Some(js::base64_encode(&compressed))))
}

// --- execution --------------------------------------------------------------------

/// A note deleted locally: drop tracking; delete a clean file.
fn apply_local_note_deletion(
    target_dir: &Path,
    record_name: &str,
    entry: &NoteEntry,
    state: &mut CloneState,
) -> Result<LocalFileState, Error> {
    let local = local_file_state(target_dir, entry, record_name, state.mode())?;
    let path = target_dir.join(&entry.file);
    let emptied = || -> Result<bool, Error> {
        Ok(read_text(&path)?.is_some_and(|text| split_frontmatter(&text, split_options(state.mode())).body.is_empty()))
    };
    if local == LocalFileState::Clean || (local == LocalFileState::Modified && emptied()?) {
        safe_unlink(&path)?;
    }
    state.notes.shift_remove(record_name);
    remove_base_copy(target_dir, record_name)?;
    // Left in the state as they are until each is gone: a failure part way
    // still gets the state written, every other note's entries in it.
    let attachments = state.attachments.get_or_insert_with(IndexMap::new);
    for removed in remove_attachments_for_note(target_dir, record_name, attachments)? {
        attachments.shift_remove(&removed);
    }
    let table_attachments = state.table_attachments.get_or_insert_with(IndexMap::new);
    for removed in remove_table_attachments_for_note(record_name, table_attachments) {
        table_attachments.shift_remove(&removed);
    }
    Ok(local)
}

/// Records a note moved to Recently Deleted in the trash registry.
fn remember_trashed_note(state: &mut CloneState, record_name: &str, file: &str) {
    let trashed = state.trashed.get_or_insert_with(IndexMap::new);
    trashed.insert(
        record_name.to_owned(),
        TrashedEntry {
            file: file.to_owned(),
            trashed_at: rt::now_ms(),
        },
    );
}

fn rejection(result: &RecordUpdateResult) -> Option<String> {
    match result {
        RecordUpdateResult::Ok(_) => None,
        RecordUpdateResult::Rejected {
            server_error_code,
            reason,
        } => Some(match reason {
            Some(r) if !r.is_empty() => format!("{server_error_code} ({r})"),
            _ => server_error_code.clone(),
        }),
    }
}

/// The rejection to report of a `records/modify` answer: in an atomic
/// request every record is refused when one is, the others with
/// `ATOMIC_ERROR`, so the one that says why comes first.
fn first_rejection(results: &[RecordUpdateResult]) -> Option<&RecordUpdateResult> {
    let rejected = |r: &&RecordUpdateResult| !r.is_ok();
    let cause = |r: &&RecordUpdateResult| matches!(r, RecordUpdateResult::Rejected { server_error_code, .. } if server_error_code != "ATOMIC_ERROR");
    results.iter().find(cause).or_else(|| results.iter().find(rejected))
}

/// What a write that carries new attachments did.
struct SentWrite {
    /// One result per record sent: the note's first, as in `updates`.
    results: Vec<RecordUpdateResult>,
    /// The state entry of each file attachment created, by `Attachment`
    /// record name: to track once every result is ok.
    attachments: Vec<(String, AttachmentEntry)>,
}

/// Sends a note's write (`note_ops`: its update or create first, then any
/// table updates) together with the attachments it removes
/// ([`attachment_removal_ops`]) and its new attachments. Each new file is read and
/// uploaded for the `Asset` field of the `Media` record it will be
/// (CloudKit's asset upload, which names the record the asset is for), and
/// then one atomic `records/modify` carries the note, a `Media` and an
/// `Attachment` record per file, and an `Attachment` per table, after the
/// removals: all of it is applied, or none.
///
/// `Ok(Err(why))` when a file can no longer be read as planned: nothing was
/// sent for the note. An upload that fails is an error like any other
/// request's; iCloud keeps nothing of an upload no record names.
fn send_with_attachment_changes<T: Transport>(
    db: &Database<T>,
    zone: &NoteZone,
    target_dir: &Path,
    note_record_name: &str,
    note_ops: Vec<RecordOp>,
    new_attachments: &[NewAttachment],
    removed_attachments: &[RemovedAttachment],
) -> Result<Result<SentWrite, String>, Error> {
    let mut ops = note_ops;
    ops.extend(attachment_removal_ops(removed_attachments));
    let mut attachments = Vec::with_capacity(new_attachments.len());
    let now_ms = rt::now_ms();
    let parent = CreateExtras {
        parent_record_name: Some(note_record_name.to_owned()),
        create_short_guid: false,
    };
    for attachment in new_attachments {
        let file = match &attachment.content {
            NewContent::File(file) => file,
            NewContent::Table(document) => {
                ops.push(RecordOp::Create {
                    record_name: attachment.attachment_record_name.clone(),
                    record_type: "Attachment".into(),
                    fields: build_table_create_fields(document, note_record_name, now_ms),
                    extras: parent.clone(),
                });
                continue;
            }
        };
        let path = target_dir.join(&file.file);
        let link = format!("attachments/{}", file.name);
        // As planned: still a regular file of a size this tool uploads (check metadata before reading).
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) => return Ok(Err(format!("{link} couldn't be read: {e}"))),
        };
        if !meta.file_type().is_file() || meta.len() == 0 || meta.len() > MAX_NEW_ATTACHMENT_BYTES {
            return Ok(Err(format!("{link} changed while it was being pushed")));
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        match std::fs::File::open(&path).and_then(|f| {
            use std::io::Read;
            f.take(MAX_NEW_ATTACHMENT_BYTES + 1).read_to_end(&mut bytes)
        }) {
            Ok(_) if !bytes.is_empty() && bytes.len() as u64 <= MAX_NEW_ATTACHMENT_BYTES => {}
            Ok(_) => return Ok(Err(format!("{link} changed while it was being pushed"))),
            Err(e) => return Ok(Err(format!("{link} couldn't be read: {e}"))),
        }
        let asset = db.upload_asset(zone, "Media", &file.media_record_name, "Asset", &bytes)?;
        let checksum = asset
            .get("fileChecksum")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_owned();
        ops.push(RecordOp::Create {
            record_name: file.media_record_name.clone(),
            record_type: "Media".into(),
            fields: build_media_create_fields(asset, &file.name),
            extras: parent.clone(),
        });
        ops.push(RecordOp::Create {
            record_name: attachment.attachment_record_name.clone(),
            record_type: "Attachment".into(),
            fields: build_attachment_create_fields(&NewAttachmentFields {
                type_uti: &file.type_uti,
                file_name: &file.name,
                media_record_name: &file.media_record_name,
                note_record_name,
                file_size: bytes.len() as u64,
                now_ms,
                dimensions: image_dimensions(&bytes),
            }),
            extras: parent.clone(),
        });
        attachments.push((
            attachment.attachment_record_name.clone(),
            AttachmentEntry {
                file: file.file.clone(),
                media_record_name: file.media_record_name.clone(),
                media_file_checksum: checksum,
                note_record_name: note_record_name.to_owned(),
            },
        ));
    }
    let results = db.modify_records_atomically(zone, &ops)?;
    Ok(Ok(SentWrite { results, attachments }))
}

/// Sends a note's updates (its own first, then any table updates): by
/// themselves, or with the attachments the note gains and loses
/// ([`send_with_attachment_changes`]).
fn send_updates<T: Transport>(
    db: &Database<T>,
    zone: &NoteZone,
    target_dir: &Path,
    note_record_name: &str,
    updates: &[RecordUpdate],
    new_attachments: &[NewAttachment],
    removed_attachments: &[RemovedAttachment],
) -> Result<Result<SentWrite, String>, Error> {
    if new_attachments.is_empty() && removed_attachments.is_empty() {
        return Ok(Ok(SentWrite {
            results: db.update_records(zone, updates)?,
            attachments: Vec::new(),
        }));
    }
    let ops = updates.iter().cloned().map(RecordOp::Update).collect();
    send_with_attachment_changes(
        db,
        zone,
        target_dir,
        note_record_name,
        ops,
        new_attachments,
        removed_attachments,
    )
}

/// Tracks the attachments a write created: from here on each one's link
/// stands for it, and its file is the download pull would have made.
fn track_new_attachments(state: &mut CloneState, attachments: Vec<(String, AttachmentEntry)>) {
    if !attachments.is_empty() {
        state.attachments.get_or_insert_with(IndexMap::new).extend(attachments);
    }
}

/// Tracks the tables among `new_attachments`, which a write to the note
/// created.
fn track_new_tables(state: &mut CloneState, note_record_name: &str, new_attachments: &[NewAttachment]) {
    for table in new_attachments.iter().filter(|a| a.is_table()) {
        track_new_table(state, &table.attachment_record_name, note_record_name);
    }
}

/// Tracks one table of a note; whether it was not tracked yet.
fn track_new_table(state: &mut CloneState, attachment_record_name: &str, note_record_name: &str) -> bool {
    let entry = TableAttachmentEntry {
        note_record_name: note_record_name.to_owned(),
    };
    let tables = state.table_attachments.get_or_insert_with(IndexMap::new);
    tables.insert(attachment_record_name.to_owned(), entry).is_none()
}

/// After a write that removed attachments went through: stops tracking
/// each, and deletes its file as pull does when an attachment disappears
/// remotely (`safe_unlink`), unless the file is still someone's: tracked
/// for another attachment, or linked from another note of the folder
/// (`attachments/` is shared by the notes of a folder).
fn forget_removed_attachments(
    target_dir: &Path,
    state: &mut CloneState,
    note_file: &str,
    removed_attachments: &[RemovedAttachment],
) -> Result<(), Error> {
    for removed in removed_attachments {
        let Some(attachments) = state.attachments.as_mut() else {
            return Ok(());
        };
        attachments.shift_remove(&removed.attachment_record_name);
        if attachments.values().any(|other| other.file == removed.file) {
            continue;
        }
        if !linked_from_another_note(target_dir, note_file, &removed.file)? {
            safe_unlink(&target_dir.join(&removed.file))?;
        }
    }
    Ok(())
}

/// Whether a note file beside `note_file` (in its directory) links to the
/// attachment file `file` (vault-root-relative).
fn linked_from_another_note(target_dir: &Path, note_file: &str, file: &str) -> Result<bool, Error> {
    let note_dir = note_dir_of(note_file);
    let link_path = posix::relative(&note_dir, file);
    let entries = match std::fs::read_dir(target_dir.join(&note_dir)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.to_lowercase().ends_with(".md") || name == posix::basename(note_file) || !entry.path().is_file() {
            continue;
        }
        // A file that can't be read as text links to nothing.
        if let Ok(text) = std::fs::read_to_string(entry.path())
            && has_attachment_link_to(&text, &link_path)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Sends every trash and every single-record update of the plan together,
/// one `records/modify` per zone (non-atomic, so each note stands alone),
/// when there are several: their results, by record name, for `execute`.
fn batch_writes<T: Transport>(
    entries: &[ExecutablePlanEntry],
    db: &Database<T>,
    target_dir: &Path,
) -> Result<HashMap<String, Vec<RecordUpdateResult>>, Error> {
    let mut by_zone: IndexMap<NoteZone, Vec<RecordUpdate>> = IndexMap::new();
    // The text each update sends, by record name.
    let mut sent: HashMap<&str, &str> = HashMap::new();
    for action in entries.iter().filter_map(|e| e.action.as_ref()) {
        match action {
            Action::Delete {
                record_name, record, ..
            } => {
                by_zone
                    .entry(note_zone(None))
                    .or_default()
                    .push(trash_update(record_name, record));
            }
            Action::Update {
                record_name,
                zone,
                updates,
                new_attachments,
                removed_attachments,
                merged,
                local_text,
                ..
            // One that carries a merge is sent when its turn comes, right
            // after checking the file is still the one the merge was made from.
            } if updates.len() == 1
                && new_attachments.is_empty()
                && removed_attachments.is_empty()
                && merged.is_none() =>
            {
                by_zone.entry(zone.clone()).or_default().push(updates[0].clone());
                sent.insert(record_name, local_text);
            }
            _ => {}
        }
    }
    let mut results = HashMap::new();
    for (zone, updates) in by_zone.into_iter().filter(|(_, u)| u.len() > 1) {
        for update in &updates {
            if let Some(text) = sent.get(update.record_name.as_str()) {
                write_sent_copy(target_dir, &update.record_name, text)?;
            }
        }
        let answers = db.update_records_independently(&zone, &updates)?;
        for (update, answer) in updates.into_iter().zip(answers) {
            results.insert(update.record_name, vec![answer]);
        }
    }
    Ok(results)
}

fn trash_update(record_name: &str, record: &CloudKitRecord) -> RecordUpdate {
    RecordUpdate {
        record_name: record_name.to_owned(),
        record_type: "Note".into(),
        record_change_tag: record.record_change_tag.clone().unwrap_or_default(),
        fields: build_note_trash_fields(record, rt::now_ms()),
        // Move the CloudKit record parent along with Folder/Folders so
        // deleting the folder this note left isn't rejected with
        // VALIDATING_REFERENCE_ERROR.
        parent_record_name: Some(TRASH_FOLDER_RECORD_NAME.to_owned()),
    }
}

/// A note's CloudKit `parent` and the folder the note is in, when they
/// differ. Moving or trashing a note here left `parent` behind before 0.20.
fn stale_parent(record: &CloudKitRecord) -> Option<(&str, String)> {
    let parent = record.parent_record_name.as_deref()?;
    let folder = reference_record_name(record.fields.get("Folder").map(|f| &f.value))?;
    (parent != folder).then_some((parent, folder))
}

/// Points the notes `names` whose CloudKit `parent` is still the folder
/// `left` at the folder they are in: iCloud refuses to delete a folder that
/// is any record's `parent` (VALIDATING_REFERENCE_ERROR). Looked up again,
/// as this push may have written them since the plan. Returns the first
/// refusal.
fn reparent_notes<T: Transport>(
    db: &Database<T>,
    state: &mut CloneState,
    left: &str,
    names: &[String],
) -> Result<Option<String>, Error> {
    let private = note_zone(None);
    let updates: Vec<RecordUpdate> = db
        .lookup_records(&private, names)?
        .iter()
        .filter(|record| !record.is_deleted())
        .filter_map(|record| {
            let (_, folder) = stale_parent(record).filter(|(parent, _)| *parent == left)?;
            Some(RecordUpdate {
                record_name: record.record_name.clone(),
                record_type: record.record_type.clone(),
                record_change_tag: record.record_change_tag.clone().unwrap_or_default(),
                fields: UpdateFields::new(),
                parent_record_name: Some(folder),
            })
        })
        .collect();
    let mut refused = None;
    for (update, result) in updates.iter().zip(db.update_records_independently(&private, &updates)?) {
        match &result {
            RecordUpdateResult::Ok(record) => follow_change_tag(state, update, record),
            rejected => refused = refused.or_else(|| rejection(rejected)),
        }
    }
    Ok(refused)
}

/// The replica this vault writes notes as, chosen on first use.
pub(super) fn own_replica(state: &mut CloneState) -> Result<[u8; 16], Error> {
    let id = state
        .replica_id
        .get_or_insert_with(|| js::base64_encode(&rt::random_bytes(16)));
    js::base64_decode(id).try_into().map_err(|_| {
        Error::CorruptStateFile("state.json has a malformed replicaId (expected 16 bytes, base64-encoded)".into())
    })
}

/// After an update that changed nothing the vault holds of a note: tracked at
/// the version before it, the note is tracked at this one.
pub(super) fn follow_change_tag(state: &mut CloneState, update: &RecordUpdate, sent: &CloudKitRecord) {
    if let Some(entry) = state.notes.get_mut(&update.record_name)
        && entry.record_change_tag == update.record_change_tag
        && let Some(tag) = &sent.record_change_tag
    {
        entry.record_change_tag = tag.clone();
    }
}

/// Runs one entry's action - icloud-md's `execute()`.
fn execute<T: Transport>(
    action: &Action,
    db: &Database<T>,
    target_dir: &Path,
    state: &mut CloneState,
    failed_folders: &mut HashSet<String>,
    batched: &mut HashMap<String, Vec<RecordUpdateResult>>,
) -> Result<ExecuteOutcome, Error> {
    let private = note_zone(None);
    match action {
        Action::CreateFolder(folder) => {
            if let Some(parent) = &folder.parent_record_name
                && failed_folders.contains(parent)
            {
                failed_folders.insert(folder.record_name.clone());
                return Ok(ExecuteOutcome::failed(format!(
                    "{}/: skipped - its parent folder could not be created",
                    folder.dir_path
                )));
            }
            mark_pending_create(
                target_dir,
                state,
                &folder.record_name,
                PendingCreate {
                    file: folder.dir_path.clone(),
                    shared_zone_owner: None,
                    folder: Some(PendingFolder {
                        title: folder.title.clone(),
                        parent_record_name: folder.parent_record_name.clone(),
                    }),
                    attachments: Vec::new(),
                    tables: Vec::new(),
                },
            )?;
            let fields = build_folder_create_fields(&folder.title, folder.parent_record_name.as_deref());
            let extras = CreateExtras {
                parent_record_name: fields.parent_record_name.clone(),
                create_short_guid: false,
            };
            let result = db.create_folder_record(&private, &folder.record_name, &fields.fields, &extras)?;
            if let RecordUpdateResult::Rejected {
                server_error_code,
                reason,
            } = &result
            {
                failed_folders.insert(folder.record_name.clone());
                return Ok(ExecuteOutcome::failed(format!(
                    "{}/: {}",
                    folder.dir_path,
                    reason.clone().unwrap_or_else(|| server_error_code.clone())
                )));
            }
            state.folders.get_or_insert_with(IndexMap::new).insert(
                folder.record_name.clone(),
                FolderEntry {
                    name: folder.title.clone(),
                    parent_record_name: folder.parent_record_name.clone(),
                    dir_name: posix::basename(&folder.dir_path).to_owned(),
                    shared_zone_owner: None,
                    permission: None,
                },
            );
            Ok(ExecuteOutcome::ok(format!("Created folder {}/", folder.dir_path)))
        }
        Action::RenameFolder { rename, record } => {
            let title = posix::basename(&rename.to).to_owned();
            let mut fields = UpdateFields::new();
            fields.insert(
                "TitleEncrypted".into(),
                UpdateFieldValue::new(serde_json::json!(js::base64_encode(title.as_bytes()))),
            );
            let result = db.update_records(
                &private,
                &[RecordUpdate {
                    record_name: rename.record_name.clone(),
                    record_type: "Folder".into(),
                    record_change_tag: record.record_change_tag.clone().unwrap_or_default(),
                    fields,
                    parent_record_name: record.parent_record_name.clone(),
                }],
            )?;
            if let Some(failure) = result.iter().find_map(rejection) {
                failed_folders.insert(rename.record_name.clone());
                return Ok(ExecuteOutcome::failed(format!(
                    "{}/: server rejected the rename: {failure}",
                    rename.from
                )));
            }
            if let Some(folder) = state.folders.as_mut().and_then(|f| f.get_mut(&rename.record_name)) {
                folder.name = title;
                folder.dir_name = posix::basename(&rename.to).to_owned();
            }
            Ok(ExecuteOutcome::ok(format!(
                "Renamed folder {}/ -> {}/",
                rename.from, rename.to
            )))
        }
        Action::DeleteFolder {
            record_name,
            dir,
            record,
            left_behind,
        } => {
            let still_holds = state
                .notes
                .values()
                .filter(|n| n.folder_record_name.as_deref() == Some(record_name.as_str()))
                .count()
                + state
                    .folders
                    .iter()
                    .flat_map(|folders| folders.values())
                    .filter(|f| f.parent_record_name.as_deref() == Some(record_name.as_str()))
                    .count();
            if still_holds > 0 {
                return Ok(ExecuteOutcome::failed(format!(
                    "{dir}/: kept - {still_holds} note(s) or folder(s) in it couldn't be removed"
                )));
            }
            if record.is_some()
                && !left_behind.is_empty()
                && let Some(failure) = reparent_notes(db, state, record_name, left_behind)?
            {
                return Ok(ExecuteOutcome::failed(format!(
                    "{dir}/: server rejected moving a note out of it: {failure}"
                )));
            }
            if let Some(record) = record
                && let Some(failure) =
                    db.delete_record(&private, record_name, record.record_change_tag.as_deref().unwrap_or(""))?
            {
                return Ok(ExecuteOutcome::failed(format!(
                    "{dir}/: server rejected the delete: {failure}"
                )));
            }
            if let Some(folders) = state.folders.as_mut() {
                folders.shift_remove(record_name);
            }
            Ok(ExecuteOutcome::ok(format!("Deleted folder {dir}/")))
        }
        Action::Move {
            record_name,
            entry,
            to_file,
            folder_record_name,
            relocated,
            dir_changed,
            record,
            retitle,
            edit,
        } => {
            if failed_folders.contains(folder_record_name) {
                return Ok(ExecuteOutcome::failed(format!(
                    "{to_file}: skipped - the folder it moved into could not be created"
                )));
            }
            // When the note changes folder, move its CloudKit parent too so
            // deleting the old folder isn't rejected with VALIDATING_REFERENCE_ERROR
            // (and a follow-up retitle doesn't write the old parent back).
            let parent_record_name = if *relocated {
                Some(folder_record_name.clone())
            } else {
                record.parent_record_name.clone()
            };
            let modify = |fields: UpdateFields, tag: String| -> Result<Result<CloudKitRecord, String>, Error> {
                let result = db.update_note_record(
                    &private,
                    &RecordUpdate {
                        record_name: record_name.clone(),
                        record_type: "Note".into(),
                        record_change_tag: tag,
                        fields,
                        parent_record_name: parent_record_name.clone(),
                    },
                )?;
                Ok(match result {
                    RecordUpdateResult::Ok(r) => Ok(*r),
                    rejected => Err(rejection(&rejected).unwrap_or_default()),
                })
            };
            let mut current: CloudKitRecord = (**record).clone();
            // Renamed within its folder (and not retitled): nothing changes in
            // iCloud, only where the file is.
            if *relocated {
                let fields = build_note_move_fields(&current, folder_record_name, rt::now_ms());
                match modify(fields, current.record_change_tag.clone().unwrap_or_default())? {
                    Ok(r) => current = r,
                    Err(failure) => {
                        return Ok(ExecuteOutcome::failed(format!(
                            "{to_file}: server rejected the move: {failure}"
                        )));
                    }
                }
            }
            if let Some(retitle) = retitle {
                let fields =
                    build_note_update_fields(&current, &retitle.payload_base64, &retitle.plain_text, rt::now_ms());
                match modify(fields, current.record_change_tag.clone().unwrap_or_default())? {
                    Ok(r) => current = r,
                    Err(failure) => {
                        return Ok(ExecuteOutcome::failed(format!(
                            "{to_file}: server rejected the retitle: {failure}"
                        )));
                    }
                }
            }
            let mut updated = entry.clone();
            updated.file = to_file.clone();
            updated.folder_record_name = Some(folder_record_name.clone());
            updated.record_change_tag = current.record_change_tag.clone().unwrap_or_default();
            updated.modification_date = match modification_date_of(&current) {
                0 => rt::now_ms(),
                ms => ms,
            };
            state.notes.insert(record_name.clone(), updated.clone());
            apply_note_file_times(&target_dir.join(to_file), &current)?;
            if *dir_changed && let Some(attachments) = state.attachments.as_mut() {
                relocate_note_attachments(target_dir, record_name, to_file, attachments)?;
            }
            let what = match (retitle.is_some(), *relocated) {
                (false, _) => "Moved",
                (true, true) => "Moved and retitled",
                (true, false) => "Retitled",
            };
            let moved = format!("{what} {} -> {to_file}", entry.file);
            let Some(edit) = edit else {
                return Ok(ExecuteOutcome::ok(moved));
            };
            // Read again: relocating attachments may have renamed links.
            let text = read_text(&target_dir.join(to_file))?.unwrap_or_default();
            let local_text = split_frontmatter(&text, split_options(state.mode())).body;
            // The edit made along with the move goes up now, not a sync later.
            let tracked = TrackedAttachments::of(state, record_name, to_file);
            let prepared = prepare_update(
                db,
                &private,
                target_dir,
                &current,
                &updated,
                &local_text,
                &tracked,
                &edit.replica,
                mtime_ms(&target_dir.join(to_file))?,
                state.mode(),
                None,
                None,
            )?;
            let prepared = match prepared {
                Ok(p) => p,
                Err(refusal) => {
                    return Ok(ExecuteOutcome::ok(format!(
                        "{moved} (its edits weren't pushed: {})",
                        Refusal::UpdatePrepare(refusal).reason()
                    )));
                }
            };
            if !prepared.updates.is_empty() {
                mark_pending_attachments(target_dir, state, record_name, to_file, &prepared.new_attachments)?;
                write_sent_copy(target_dir, record_name, &local_text)?;
                let sent = match send_updates(
                    db,
                    &private,
                    target_dir,
                    record_name,
                    &prepared.updates,
                    &prepared.new_attachments,
                    &prepared.removed_attachments,
                )? {
                    Ok(sent) => sent,
                    Err(failure) => {
                        return Ok(ExecuteOutcome::ok(format!(
                            "{moved} (its edits weren't pushed: {failure})"
                        )));
                    }
                };
                let results = sent.results;
                if let Some(failure) = first_rejection(&results).and_then(rejection) {
                    return Ok(ExecuteOutcome::ok(format!(
                        "{moved} (its edits weren't pushed: {failure})"
                    )));
                }
                track_new_attachments(state, sent.attachments);
                track_new_tables(state, record_name, &prepared.new_attachments);
                forget_removed_attachments(target_dir, state, to_file, &prepared.removed_attachments)?;
                if let Some(RecordUpdateResult::Ok(note)) = results.first()
                    && note.record_name == *record_name
                {
                    updated.record_change_tag = note.record_change_tag.clone().unwrap_or_default();
                    if let ms @ 1.. = modification_date_of(note) {
                        updated.modification_date = ms;
                    }
                    apply_note_file_times(&target_dir.join(to_file), note)?;
                    state.notes.insert(record_name.clone(), updated);
                }
            }
            write_base_copy(target_dir, record_name, &local_text)?;
            record_epoch(target_dir, record_name, &history_record_names(state, record_name))?;
            Ok(ExecuteOutcome::ok(format!("{moved}, with its edits")))
        }
        Action::DeleteAlreadyGone { record_name, entry } => {
            apply_local_note_deletion(target_dir, record_name, entry, state)?;
            if let Some(trashed) = &mut state.trashed {
                trashed.shift_remove(record_name);
            }
            Ok(ExecuteOutcome::ok(format!(
                "{}: already deleted remotely - removed from tracking",
                entry.file
            )))
        }
        Action::DeleteAlreadyTrashed { record_name, entry } => {
            apply_local_note_deletion(target_dir, record_name, entry, state)?;
            remember_trashed_note(state, record_name, &entry.file);
            Ok(ExecuteOutcome::ok(format!(
                "{}: already in Recently Deleted - removed from tracking",
                entry.file
            )))
        }
        Action::Delete {
            record_name,
            entry,
            record,
        } => {
            let result = match batched.remove(record_name).and_then(|mut r| r.pop()) {
                Some(result) => result,
                None => db.update_note_record(&private, &trash_update(record_name, record))?,
            };
            if let Some(failure) = rejection(&result) {
                return Ok(ExecuteOutcome::failed(format!(
                    "{}: server rejected the delete: {failure}",
                    entry.file
                )));
            }
            apply_local_note_deletion(target_dir, record_name, entry, state)?;
            remember_trashed_note(state, record_name, &entry.file);
            Ok(ExecuteOutcome::ok(format!("Moved {} to Recently Deleted", entry.file)))
        }
        Action::Create {
            file,
            local_text,
            payload_base64,
            plain_text,
            folder_record_name,
            shared_zone_owner,
            modification_date_ms,
            new_attachments,
        } => {
            if failed_folders.contains(folder_record_name) {
                return Ok(ExecuteOutcome::failed(format!(
                    "{file}: skipped - the folder it belongs in could not be created"
                )));
            }
            let record_name = rt::random_uuid();
            mark_pending_create(
                target_dir,
                state,
                &record_name,
                PendingCreate::of_note(file, shared_zone_owner.as_deref(), new_attachments),
            )?;
            let zone = note_zone(shared_zone_owner.as_deref());
            let fields = build_note_create_fields(
                payload_base64,
                plain_text,
                *modification_date_ms,
                folder_record_name,
                shared_zone_owner.as_deref(),
            );
            let extras = if shared_zone_owner.is_some() {
                CreateExtras {
                    parent_record_name: Some(folder_record_name.clone()),
                    create_short_guid: true,
                }
            } else {
                CreateExtras::default()
            };
            let (result, attachments) = if new_attachments.is_empty() {
                (
                    db.create_note_record(&zone, &record_name, &fields, &extras)?,
                    Vec::new(),
                )
            } else {
                // The note and its attachments are created together, or not
                // at all.
                let create = RecordOp::Create {
                    record_name: record_name.clone(),
                    record_type: "Note".into(),
                    fields,
                    extras,
                };
                let sent = match send_with_attachment_changes(
                    db,
                    &zone,
                    target_dir,
                    &record_name,
                    vec![create],
                    new_attachments,
                    &[],
                )? {
                    Ok(sent) => sent,
                    Err(failure) => return Ok(ExecuteOutcome::failed(format!("{file}: {failure}"))),
                };
                match first_rejection(&sent.results) {
                    Some(rejected) => (rejected.clone(), Vec::new()),
                    None => match sent.results.into_iter().next() {
                        Some(note) => (note, sent.attachments),
                        None => return Ok(ExecuteOutcome::failed(format!("{file}: the server gave no answer"))),
                    },
                }
            };
            let created = match result {
                RecordUpdateResult::Ok(r) => *r,
                rejected => {
                    return Ok(ExecuteOutcome::failed(format!(
                        "{file}: server rejected the create: {}",
                        rejection(&rejected).unwrap_or_default()
                    )));
                }
            };
            track_new_attachments(state, attachments);
            track_new_tables(state, &record_name, new_attachments);
            state.notes.insert(
                record_name.clone(),
                NoteEntry {
                    file: file.clone(),
                    record_change_tag: created.record_change_tag.clone().unwrap_or_default(),
                    modification_date: match modification_date_of(&created) {
                        0 => *modification_date_ms,
                        ms => ms,
                    },
                    folder_record_name: Some(folder_record_name.clone()),
                    shared_zone_owner: shared_zone_owner.clone(),
                    ..Default::default()
                },
            );
            write_base_copy(target_dir, &record_name, local_text)?;
            let path = target_dir.join(file);
            let text = read_text(&path)?.unwrap_or_default();
            let envelope = split_frontmatter(&text, split_options(state.mode()));
            write_note_file(
                &path,
                &join_frontmatter(&set_note_id(&envelope.frontmatter, &record_name), &envelope.body),
            )?;
            apply_note_file_times(&path, &created)?;
            if let Some(value) = created.fields.get("TextDataEncrypted").and_then(|f| f.value.as_str()) {
                record_version(
                    target_dir,
                    &VersionSnapshotInput::note(
                        &record_name,
                        created.record_change_tag.as_deref().unwrap_or(""),
                        value,
                    ),
                )?;
            }
            record_epoch(target_dir, &record_name, &history_record_names(state, &record_name))?;
            Ok(ExecuteOutcome::ok(format!(
                "Created {file}{}",
                with_its(new_attachments, "")
            )))
        }
        Action::WriteMerge {
            record_name,
            entry,
            merged,
        } => {
            if !merged.still_as_planned(target_dir, &entry.file, state.mode())? {
                return Ok(ExecuteOutcome::changed_since_planned(&entry.file));
            }
            apply_remote_merge(target_dir, state, record_name, entry, merged)?;
            follow_remote_title(target_dir, state, record_name, &entry.file, merged)?;
            Ok(ExecuteOutcome::ok(format!(
                "{}: merged the remote change into your edit",
                entry.file
            )))
        }
        Action::Rebase {
            record_name,
            file,
            local_text,
            merged,
        } => {
            if let Some(merged) = merged {
                if !merged.still_as_planned(target_dir, file, state.mode())? {
                    return Ok(ExecuteOutcome::changed_since_planned(file));
                }
                write_note_file(&target_dir.join(file), &merged.file_text)?;
                if let Some(entry) = state.notes.get_mut(record_name) {
                    entry.record_change_tag = merged.remote_tag.clone();
                }
                follow_remote_title(target_dir, state, record_name, file, merged)?;
            }
            write_base_copy(target_dir, record_name, local_text)?;
            Ok(ExecuteOutcome::ok(format!("{file}: no server-side change needed")))
        }
        Action::Update {
            record_name,
            entry,
            zone,
            updates,
            note_text_updated,
            local_text,
            requested_title,
            modification_date_ms,
            merged,
            new_attachments,
            removed_attachments,
        } => {
            if let Some(merged) = merged
                && !merged.still_as_planned(target_dir, &entry.file, state.mode())?
            {
                return Ok(ExecuteOutcome::changed_since_planned(&entry.file));
            }
            mark_pending_attachments(target_dir, state, record_name, &entry.file, new_attachments)?;
            let sent = match batched.remove(record_name) {
                Some(results) => SentWrite {
                    results,
                    attachments: Vec::new(),
                },
                None => {
                    // Not a merge's: the file never read as the merged text,
                    // so it can't be the file's ancestor.
                    if merged.is_none() {
                        write_sent_copy(target_dir, record_name, local_text)?;
                    }
                    match send_updates(
                        db,
                        zone,
                        target_dir,
                        record_name,
                        updates,
                        new_attachments,
                        removed_attachments,
                    )? {
                        Ok(sent) => sent,
                        Err(failure) => return Ok(ExecuteOutcome::failed(format!("{}: {failure}", entry.file))),
                    }
                }
            };
            let results = sent.results;
            if let Some(failed) = first_rejection(&results)
                && let RecordUpdateResult::Rejected {
                    server_error_code,
                    reason,
                } = failed
            {
                let detail = reason
                    .as_deref()
                    .filter(|r| !r.is_empty())
                    .map(|r| format!(" ({r})"))
                    .unwrap_or_default();
                let message = if server_error_code == "CONFLICT" {
                    format!(
                        "{}: rejected by the server as a conflicting change{detail} - run \"pull\" first",
                        entry.file
                    )
                } else {
                    format!(
                        "{}: server rejected the update: {server_error_code}{detail}",
                        entry.file
                    )
                };
                return Ok(ExecuteOutcome::failed(message));
            }
            track_new_attachments(state, sent.attachments);
            track_new_tables(state, record_name, new_attachments);
            forget_removed_attachments(target_dir, state, &entry.file, removed_attachments)?;
            let mut file = entry.file.clone();
            if let Some(merged) = merged {
                write_note_file(&target_dir.join(&entry.file), &merged.file_text)?;
                if let Some(tracked) = state.notes.get_mut(record_name) {
                    tracked.record_change_tag = merged.remote_tag.clone();
                }
                file = follow_remote_title(target_dir, state, record_name, &entry.file, merged)?;
            }
            if *note_text_updated
                && let Some(RecordUpdateResult::Ok(note)) = results.first()
                && note.record_name == *record_name
            {
                let mut updated = entry.clone();
                updated.file = file.clone();
                updated.record_change_tag = note.record_change_tag.clone().unwrap_or_default();
                updated.modification_date = match modification_date_of(note) {
                    0 => *modification_date_ms,
                    ms => ms,
                };
                if requested_title.is_some() {
                    updated.frontmatter_title = requested_title.clone();
                }
                state.notes.insert(record_name.clone(), updated);
                apply_note_file_times(&target_dir.join(&file), note)?;
            }
            write_base_copy(target_dir, record_name, local_text)?;
            record_epoch(target_dir, record_name, &history_record_names(state, record_name))?;
            Ok(ExecuteOutcome::ok(format!(
                "Pushed {}{}",
                entry.file,
                attachment_changes_suffix(new_attachments, removed_attachments)
            )))
        }
    }
}

/// `runPush`.
pub fn run_push_with(
    connector: &dyn Connector,
    target_dir: &Path,
    on_status: &mut dyn FnMut(&str),
    options: &PushOptions,
) -> Result<PushResult, Error> {
    let dry_run = options.dry_run;
    let committed = options.committed.then(|| Committed::read(target_dir)).transpose()?;
    let BuildPushPlanResult {
        mut state,
        entries,
        notices,
        remote,
    } = if dry_run {
        without_recording(|| build_push_plan(connector, target_dir, on_status, committed.as_ref()))?
    } else {
        build_push_plan(connector, target_dir, on_status, committed.as_ref())?
    };
    let serialized: Vec<PlanEntry> = entries.iter().map(|e| e.entry.clone()).collect();
    let unchanged = count_unchanged_notes(&serialized, state.notes.len());

    // Before anything is sent: a note whose file is gone (or emptied) is a
    // note to delete, and most of the vault at once is not deleted unasked.
    let mut notices = notices;
    // Only what would be sent: a note iCloud no longer has, or has in
    // Recently Deleted already, is merely no longer tracked.
    let deletions = entries
        .iter()
        .filter(|e| matches!(e.action, Some(Action::Delete { .. })))
        .count();
    // Measured against the account's own notes: one that someone else
    // shares is never deleted from here, however many of those there are.
    let own = own_notes(&state);
    // What is committed was asked about then.
    if !options.allow_deletes && !options.committed && too_many_deletions(deletions, own) {
        let total = state.notes.len();
        if !dry_run {
            return Err(Error::TooManyDeletions { deletions, total });
        }
        notices.push(too_many_notice(deletions, total, "push"));
    }

    if entries.is_empty() {
        return Ok(PushResult {
            dry_run,
            pushed: (!dry_run).then_some(0),
            entries: Vec::new(),
            unchanged,
            notices,
        });
    }
    if dry_run {
        return Ok(PushResult {
            dry_run,
            pushed: None,
            entries: serialized
                .into_iter()
                .map(|entry| PushEntryResult { entry, outcome: None })
                .collect(),
            unchanged,
            notices,
        });
    }

    let mut pushed = 0;
    let mut results = Vec::with_capacity(entries.len());
    let mut failed_folders: HashSet<String> = HashSet::new();
    let mut batched = match &remote {
        Some(remote) => batch_writes(&entries, &remote.db, target_dir)?,
        None => HashMap::new(),
    };
    for plan_entry in &entries {
        let serialized = plan_entry.entry.clone();
        let (Some(action), Some(remote)) = (&plan_entry.action, &remote) else {
            results.push(PushEntryResult {
                entry: serialized,
                outcome: None,
            });
            continue;
        };
        let outcome = match execute(
            action,
            &remote.db,
            target_dir,
            &mut state,
            &mut failed_folders,
            &mut batched,
        ) {
            Ok(outcome) => outcome,
            Err(e) => {
                // What the entries before this one did is in iCloud and in
                // the vault already (a created note's file carries its new
                // id): record it, or the next push creates those notes again.
                let _ = write_clone_state(target_dir, &state);
                return Err(e);
            }
        };
        // The entry's requests were answered: what it was creating is
        // either tracked now or was refused. (An error above leaves the
        // mark, for the next push to ask iCloud about.)
        let cleared = state.extra.remove(PENDING_CREATES_KEY).is_some();
        // Saved entry by entry (an unchanged state is not rewritten): a run
        // that is killed never gets to the write below, and a note it
        // created would be created again by the next push.
        write_clone_state(target_dir, &state)?;
        if cleared {
            crate::crash::point(crate::crash::PENDING_CREATES_CLEAR);
        }
        if plan_entry.entry.resolution == PlanResolution::Ready && outcome.succeeded && !outcome.skipped {
            pushed += 1;
        }
        results.push(PushEntryResult {
            entry: serialized,
            outcome: Some(outcome),
        });
    }
    write_clone_state(target_dir, &state)?;
    Ok(PushResult {
        dry_run,
        pushed: Some(pushed),
        entries: results,
        unchanged,
        notices,
    })
}
