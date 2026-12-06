//! The push plan: entries, their JSON projection, and every refusal and
//! conflict push can plan, enumerated. Originally derived from icloud-md.
//!
//! Every way push can refuse or conflict is one [`Refusal`] variant; reason
//! interpolations become fields. [`Refusal::reason`] is what lands in
//! `PlanEntry.reason` (and so in `status`'s JSON data).
//!
//! Some reasons are reported as `"<file>: <message>"` in the push summary
//! and without the prefix in the plan entry; those messages are [`PrepareRefusal`] / [`TextUpdateRefusal`], whose
//! `message()` is the unprefixed text.

use serde::{Deserialize, Serialize};

use crate::js::posix;
use crate::md::frontmatter::NOTE_ID_KEY;
use crate::md::frontmatter::NOTE_TITLE_KEY;

/// `PlanEntryKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlanEntryKind {
    Create,
    CreateFolder,
    /// A folder directory renamed here: the folder record is retitled.
    RenameFolder,
    /// A folder directory deleted here: the emptied folder record goes too.
    DeleteFolder,
    Update,
    Delete,
    Move,
    Rename,
}

/// `PlanResolution`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlanResolution {
    Ready,
    Refused,
    Conflict,
    Noop,
}

/// `sharedNoteWriteRefusal`'s two answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SharedWriteRefusal {
    IndividuallyShared,
    ReadOnlyFolder,
}

impl SharedWriteRefusal {
    pub fn message(self) -> &'static str {
        match self {
            SharedWriteRefusal::IndividuallyShared => {
                "individually-shared notes can't be edited yet - only notes inside a shared folder can"
            }
            SharedWriteRefusal::ReadOnlyFolder => {
                "this shared folder is read-only for you - the server would reject the edit"
            }
        }
    }
}

/// Folder-creation refusals: why a directory can't
/// become a Notes folder. Shown in place of the generic "can't become one of
/// the account's folders" when present.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FolderRefusal {
    /// `walked` is the path prefix reached.
    SharerHome {
        walked: String,
    },
    SharedFolder {
        walked: String,
    },
    Hidden {
        segment: String,
    },
    ReservedAttachments {
        segment: String,
    },
    ReservedStateDir {
        segment: String,
    },
}

impl FolderRefusal {
    pub fn message(&self) -> String {
        match self {
            FolderRefusal::SharerHome { walked } => format!(
                "\"{walked}/\" is another user's shared area - folders can only be created in your own Notes, \
                 so create it in their shared folder from Notes instead"
            ),
            FolderRefusal::SharedFolder { walked } => format!(
                "\"{walked}/\" is a shared folder - this tool can't create folders inside someone else's share; \
                 create it in Notes, pull, then move the file into it"
            ),
            FolderRefusal::Hidden { segment } => {
                format!("\"{segment}\" is a hidden directory - this tool won't create a Notes folder for one")
            }
            FolderRefusal::ReservedAttachments { segment } => {
                format!("\"{segment}\" is reserved for a folder's downloaded attachments")
            }
            FolderRefusal::ReservedStateDir { segment } => {
                format!("\"{segment}\" is reserved for this tool's own vault state")
            }
        }
    }
}

/// `restore <file>` advice suffix shared by several refusals.
fn restore_advice(file: &str) -> String {
    format!("Run \"icloud-notes restore {file}\" to discard your local edit.")
}

/// Refusals while preparing a note's text update. `file` is the
/// entry's file as `prepareNoteTextUpdate` saw it (the move target for a
/// retitle).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TextUpdateRefusal {
    /// 1926
    NoTextData,
    /// 1939
    NotRoundTrip,
    /// 1955
    TouchesEmbed { file: String },
    /// The edit changes text that carries content this tool can't place
    /// (`unplaced_content`).
    TouchesUnplacedContent { file: String },
    /// 1964
    DecoderDisagreement,
    /// `reconcileNoteFormat`'s reason, passed through.
    Reconcile { reason: String, file: String },
    /// 1981
    RebuiltDecodeFailed,
    /// 1989
    RebuiltEmbedFailed,
    /// 1998
    RebuiltFormatFailed,
    /// a thrown error's message.
    Exception { message: String },
}

impl TextUpdateRefusal {
    pub fn message(&self) -> String {
        match self {
            TextUpdateRefusal::NoTextData => "remote note has no readable text data".into(),
            TextUpdateRefusal::NotRoundTrip => {
                "the note's document doesn't round-trip byte-for-byte through our model - refusing to edit".into()
            }
            TextUpdateRefusal::TouchesEmbed { file } => format!(
                "this edit would delete or move an embedded object - embeds can only be edited in Notes itself. {}",
                restore_advice(file)
            ),
            TextUpdateRefusal::TouchesUnplacedContent { file } => format!(
                "this edit changes text that carries embedded content this tool can't read - leave that text as it \
                 is (the rest of the note can be edited), or edit it in Notes itself. {}",
                restore_advice(file)
            ),
            TextUpdateRefusal::DecoderDisagreement => {
                "decoder disagreement on the note's current text - refusing to edit".into()
            }
            TextUpdateRefusal::Reconcile { reason, file } => format!("{reason}. {}", restore_advice(file)),
            TextUpdateRefusal::RebuiltDecodeFailed => {
                "rebuilt document failed decode verification - refusing to push".into()
            }
            TextUpdateRefusal::RebuiltEmbedFailed => {
                "rebuilt document failed embed-structure verification - refusing to push".into()
            }
            TextUpdateRefusal::RebuiltFormatFailed => {
                "rebuilt document failed formatting verification - refusing to push".into()
            }
            TextUpdateRefusal::Exception { message } => message.clone(),
        }
    }
}

/// `prepareUpdate` / `prepareEmbedCandidate` / `restoreStrippedTitle`
/// outcomes that stop an update. `file` is
/// `entry.file`. All are `refused` except `TableGoneRemotely` (a conflict).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PrepareRefusal {
    /// `detail` is "undecodable" | "missing-body" | "deleted".
    NoLongerEditable { detail: String },
    /// 1496
    Unpublishable {
        unpublishable_reason: Option<String>,
        file: String,
    },
    /// `parseNoteMarkdown`'s reason (plain path).
    Markdown { reason: String, file: String },
    /// `planEmbedRepresentations`'s reason.
    EmbedPlan { reason: String, file: String },
    /// `parseNoteMarkdown`'s reason (embed path).
    EmbedMarkdown { reason: String, file: String },
    /// Why a linked file can't be added as a new attachment.
    NewAttachment { reason: String, file: String },
    /// Why an attachment whose link is gone can't be removed.
    RemovedAttachment { reason: String, file: String },
    /// (conflict)
    TableGoneRemotely,
    /// The lookup of the note's tables or of the attachments it removes
    /// answered an error for one: whether it still exists isn't known.
    LookupFailed { server_error_code: String },
    /// `prepareTableAttachmentUpdate`'s reason.
    TableUpdate { reason: String, file: String },
    /// 1865
    TitleHasEmbedCannotRetitle,
    /// 1877
    NoTitleParagraph,
    /// via `prepareNoteTextUpdate`.
    TextUpdate(TextUpdateRefusal),
}

impl PrepareRefusal {
    fn is_conflict(&self) -> bool {
        matches!(self, PrepareRefusal::TableGoneRemotely)
    }

    pub fn message(&self) -> String {
        match self {
            PrepareRefusal::NoLongerEditable { detail } => {
                format!("remote note is no longer safely editable ({detail})")
            }
            PrepareRefusal::Unpublishable {
                unpublishable_reason,
                file,
            } => format!(
                "this note {} - it can't be safely edited. {}",
                unpublishable_reason
                    .as_deref()
                    .unwrap_or("contains content this tool can't parse"),
                restore_advice(file)
            ),
            PrepareRefusal::Markdown { reason, file }
            | PrepareRefusal::EmbedPlan { reason, file }
            | PrepareRefusal::EmbedMarkdown { reason, file }
            | PrepareRefusal::NewAttachment { reason, file }
            | PrepareRefusal::RemovedAttachment { reason, file }
            | PrepareRefusal::TableUpdate { reason, file } => format!("{reason}. {}", restore_advice(file)),
            PrepareRefusal::TableGoneRemotely => {
                "a table in this note no longer exists remotely - run \"pull\" to reconcile".into()
            }
            PrepareRefusal::LookupFailed { server_error_code } => format!(
                "iCloud couldn't look up a table or attachment of this note ({server_error_code}), so nothing was \
                 sent for it - push again later"
            ),
            PrepareRefusal::TitleHasEmbedCannotRetitle => format!(
                "this note's title contains an embedded object, so \"{NOTE_TITLE_KEY}\" can't retitle it - \
                 retitle it in Notes instead."
            ),
            PrepareRefusal::NoTitleParagraph => {
                "the remote note has no title paragraph to restore - refusing to edit".into()
            }
            PrepareRefusal::TextUpdate(r) => r.message(),
        }
    }
}

/// Retitle refusals, for a move pair whose
/// rename retitles the note. Every one is wrapped as
/// `"{inner} - rename the file back to {basename(previous_file)}, or retitle
/// the note in Notes instead"`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RetitleRefusal {
    /// 1720
    NoLongerEditable { detail: String },
    /// 1724
    Unpublishable { unpublishable_reason: Option<String> },
    /// 1731
    TitleHasEmbed,
    /// the `TextUpdateRefusal`, whose message carries no `"{toFile}: "`
    /// prefix (the JS strips it with `.replace`, first occurrence).
    TextUpdate(TextUpdateRefusal),
}

impl RetitleRefusal {
    fn inner(&self) -> String {
        match self {
            RetitleRefusal::NoLongerEditable { detail } => {
                format!("renaming this note would retitle it, but the note is no longer safely editable ({detail})")
            }
            RetitleRefusal::Unpublishable { unpublishable_reason } => format!(
                "renaming this note would retitle it, but this note {}",
                unpublishable_reason
                    .as_deref()
                    .unwrap_or("contains content this tool can't parse")
            ),
            RetitleRefusal::TitleHasEmbed => {
                "this note's title contains an embedded object, so its file name doesn't carry the title".into()
            }
            RetitleRefusal::TextUpdate(r) => format!("renaming this note would retitle it, but {}", r.message()),
        }
    }

    pub fn message(&self, previous_file: &str) -> String {
        format!(
            "{} - rename the file back to {}, or retitle the note in Notes instead",
            self.inner(),
            posix::basename(previous_file)
        )
    }
}

/// Every refused/conflict plan entry push can produce. See the module doc.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Refusal {
    // --- plan-time, no network (buildPushPlan) ---
    /// (rename, conflict)
    PendingRename,
    /// (update, refused)
    UpdateSharedNote(SharedWriteRefusal),
    /// (update, conflict)
    UpdateConflictMarkers,
    /// (update, refused); `file` = entry.file
    UpdateUnknownContent { file: String },
    /// (create, refused): one of several files sharing an `apple-note-id`
    /// whose note's own file is gone. `others` = the other claiming files in
    /// claim order; `other_count` = `claim.files.length - 1`.
    AmbiguousNoteId {
        other_count: usize,
        others: Vec<String>,
        tracked_file: Option<String>,
    },
    /// (delete, refused)
    DeleteSharedNote { file: String },
    /// (delete, refused): the lookup of the note answered an error, so
    /// whether it still exists isn't known.
    DeleteLookupFailed { server_error_code: String },
    /// (update, move, folder rename or delete; refused): the lookup of the
    /// record answered an error, so whether it still exists isn't known.
    LookupFailed { server_error_code: String },
    /// (move, refused); `previous_file` = the tracked path
    MoveSharedNote { previous_file: String },
    /// (move, refused)
    MoveIntoUnfolderableDir {
        dir: String,
        folder_refusal: Option<FolderRefusal>,
    },
    /// (move, refused)
    MoveIntoSharerArea,
    /// (create, refused)
    CreateInUnfolderableDir {
        dir: String,
        folder_refusal: Option<FolderRefusal>,
    },
    /// (create, refused)
    CreateLooseInSharerHome,
    /// (create, refused)
    CreateInReadOnlyShare,
    /// (create, conflict): the folder's share is gone from iCloud (revoked
    /// since the last pull).
    CreateInGoneShare,
    /// (create, refused)
    CreateEmptyFile,
    /// (create, refused - unlike the update case)
    CreateConflictMarkers,
    /// (create, refused)
    CreateUnknownContent,
    /// (create, refused)
    CreateEmbedMarker,
    /// (create, refused): why a linked file can't be added as a new
    /// attachment.
    CreateNewAttachment { reason: String },

    // --- after the live lookup ---
    /// (move, conflict)
    MoveGoneRemotely,
    /// (move, conflict)
    MoveChangedRemotely,
    /// A folder renamed here that no longer exists remotely.
    FolderGoneRemotely,
    /// A folder deleted here that another device put a note or folder in
    /// since the last pull.
    FolderChangedRemotely,
    /// A folder deleted here that still holds notes pull never tracks
    /// (locked or unreadable ones), so it only looked empty.
    FolderHoldsUnsyncableNotes { count: usize },
    /// (move): `prepareRetitle` refused; `previous_file` = tracked path.
    MoveRetitle {
        refusal: RetitleRefusal,
        previous_file: String,
    },
    /// (create, refused): `parseNoteMarkdown`'s reason.
    CreateMarkdown { reason: String },
    /// (create, refused): `reconcileNoteFormat`'s reason.
    CreateReconcile { reason: String },
    /// (create, refused)
    CreateVerificationFailed,
    /// (create, refused): a thrown error's message.
    CreateBuildError { message: String },
    /// (update, conflict)
    UpdateGoneRemotely,
    /// (update, conflict): changed remotely and not eagerly mergeable.
    UpdateChangedRemotelyUnmergeable,
    /// (update, conflict): `planRemoteChangedMerge` left markers.
    MergedWithConflicts,
    /// (update, refused): title-only candidate, shared note.
    TitleOnlySharedNote(SharedWriteRefusal),
    /// (update): `prepareUpdate` stopped.
    UpdatePrepare(PrepareRefusal),
}

impl Refusal {
    pub fn resolution(&self) -> PlanResolution {
        use Refusal::*;
        match self {
            PendingRename
            | UpdateConflictMarkers
            | MoveGoneRemotely
            | MoveChangedRemotely
            | FolderGoneRemotely
            | FolderChangedRemotely
            | UpdateGoneRemotely
            | UpdateChangedRemotelyUnmergeable
            | MergedWithConflicts
            | CreateInGoneShare => PlanResolution::Conflict,
            UpdatePrepare(p) if p.is_conflict() => PlanResolution::Conflict,
            _ => PlanResolution::Refused,
        }
    }

    /// The plan entry's `reason`, verbatim.
    pub fn reason(&self) -> String {
        use Refusal::*;
        match self {
            PendingRename => {
                "rename deferred by a previous pull and not yet performed - rename it, or run \"pull\" to have it done for you"
                    .into()
            }
            UpdateSharedNote(r) | TitleOnlySharedNote(r) => r.message().into(),
            UpdateConflictMarkers | CreateConflictMarkers => {
                "still contains diff3 conflict markers - resolve them before pushing".into()
            }
            UpdateUnknownContent { file } => format!(
                "this file still has the \"Unparsed content\" banner an older version of this tool wrote for a note \
                 it couldn't read - run \"icloud-notes restore {file}\" to discard your local edit, and \"pull\" \
                 then writes the note as Markdown that can be edited."
            ),
            AmbiguousNoteId { other_count, others, tracked_file } => format!(
                "shares its \"{NOTE_ID_KEY}\" with {other_count} other file(s) ({}), and the note's own file ({}) is gone, \
                 so which one is the original can't be told apart - remove the \"{NOTE_ID_KEY}\" line from every copy but \
                 one, then push again. The note itself is left untouched in the meantime.",
                others.join(", "),
                tracked_file.as_deref().unwrap_or("unknown")
            ),
            DeleteSharedNote { file } => format!(
                "deleting notes shared by someone else isn't supported - run \"icloud-notes restore {file}\" to bring the file back"
            ),
            DeleteLookupFailed { server_error_code } => format!(
                "iCloud couldn't look this note up ({server_error_code}), so it wasn't deleted - push again later"
            ),
            LookupFailed { server_error_code } => format!(
                "iCloud couldn't look this up ({server_error_code}), so nothing was sent for it - push again later"
            ),
            MoveSharedNote { previous_file } => format!(
                "renaming or moving notes shared by someone else isn't supported yet - move the file back to {previous_file}"
            ),
            MoveIntoUnfolderableDir { dir, folder_refusal } => match folder_refusal {
                Some(r) => r.message(),
                None => format!("moved into \"{dir}/\", which can't become one of the account's folders"),
            },
            MoveIntoSharerArea => "moved into a sharer's area - notes can't be moved into someone else's share".into(),
            CreateInUnfolderableDir { dir, folder_refusal } => match folder_refusal {
                Some(r) => r.message(),
                None => format!("sits in \"{dir}/\", which can't become one of the account's folders"),
            },
            CreateLooseInSharerHome => {
                "sits loose at the top of a sharer's area - notes can only be created inside one of their shared folders".into()
            }
            CreateInReadOnlyShare => {
                "sits in a shared folder you only have read access to - the server would reject the create".into()
            }
            CreateInGoneShare => {
                "sits in a shared folder that is no longer shared with you - run \"pull\" to reconcile".into()
            }
            CreateEmptyFile => "the file is empty - nothing to create".into(),
            CreateUnknownContent => "this file contains the unknown-content banner - remove it before pushing".into(),
            CreateEmbedMarker => "contains an embed marker, but this tool can't create embeds - remove it before pushing".into(),
            FolderChangedRemotely => "another device put a note or folder in it since the last pull - \
                                      run \"pull\", then delete it again"
                .into(),
            FolderHoldsUnsyncableNotes { count } => format!(
                "still holds {count} note(s) this tool can't sync (locked or unreadable ones), which deleting it \
                 would strand - move or delete them in Notes first; \"pull\" brings the directory back"
            ),
            MoveGoneRemotely | UpdateGoneRemotely | FolderGoneRemotely => {
                "no longer exists remotely - run \"pull\" to reconcile".into()
            }
            MoveChangedRemotely => {
                "changed remotely since the last pull - run \"pull\" first".into()
            }
            MoveRetitle { refusal, previous_file } => refusal.message(previous_file),
            CreateMarkdown { reason } | CreateReconcile { reason } | CreateNewAttachment { reason } => reason.clone(),
            CreateVerificationFailed => "built document failed decode verification - refusing to create".into(),
            CreateBuildError { message } => message.clone(),
            UpdateChangedRemotelyUnmergeable => {
                "changed remotely since the last pull - run \"pull\" (which merges) first".into()
            }
            MergedWithConflicts => {
                "changed remotely since the last pull - merged with conflict markers, resolve manually".into()
            }
            UpdatePrepare(p) => p.message(),
        }
    }
}

/// `PlanEntry`: what `buildPushPlan` produces (push's `execute` half lives
/// in `push.rs`), and the JSON shape of `status` / `push --dry-run` entries,
/// keys in this order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEntry {
    pub kind: PlanEntryKind,
    pub file: String,
    pub resolution: PlanResolution,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_rename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remark: Option<String>,
}

impl PlanEntry {
    /// An entry with no reason.
    pub fn new(kind: PlanEntryKind, file: impl Into<String>, resolution: PlanResolution) -> Self {
        PlanEntry {
            kind,
            file: file.into(),
            resolution,
            reason: None,
            previous_file: None,
            pending_rename: None,
            folder_title: None,
            remark: None,
        }
    }

    /// A refused or conflicting entry: resolution and reason from `refusal`.
    pub fn refused(kind: PlanEntryKind, file: impl Into<String>, refusal: Refusal) -> Self {
        let mut entry = PlanEntry::new(kind, file, refusal.resolution());
        entry.reason = Some(refusal.reason());
        entry
    }
}

fn label_of(kind: PlanEntryKind) -> &'static str {
    match kind {
        PlanEntryKind::Create => "new file:",
        PlanEntryKind::CreateFolder => "new dir:",
        PlanEntryKind::RenameFolder => "renamed:",
        PlanEntryKind::DeleteFolder => "deleted:",
        PlanEntryKind::Update => "modified:",
        PlanEntryKind::Delete => "deleted:",
        PlanEntryKind::Move => "moved:",
        PlanEntryKind::Rename => "rename:",
    }
}

/// `LABEL_WIDTH`: the longest label.
const LABEL_WIDTH: usize = 9;

/// The status-style listing of the plan (human text): of what a push did,
/// or, with the count of `unchanged` notes, the preview of what one would do
/// (`status`, `push --dry-run`).
pub fn render_plan(
    entries: &[PlanEntry],
    format_path: &dyn Fn(&str) -> String,
    unchanged: Option<usize>,
) -> Vec<String> {
    use super::report::{LISTING_INDENT, labelled_line, remark_line};
    let visible: Vec<&PlanEntry> = entries
        .iter()
        .filter(|e| e.resolution != PlanResolution::Noop)
        .collect();
    if visible.is_empty() {
        return vec![match unchanged {
            Some(n) if n > 0 => format!(
                "Nothing to push; all {n} {} the last pull.",
                if n == 1 { "note matches" } else { "notes match" }
            ),
            _ => "Nothing to push.".into(),
        }];
    }

    let mut lines: Vec<String> = Vec::new();
    if unchanged.is_some() {
        lines.push("Changes not yet pushed to iCloud:".into());
        lines.push("  (use \"icloud notes sync --only push\" to send them)".into());
        lines.push("  (use \"icloud-notes restore <file>\" to discard a local edit)".into());
        lines.push(String::new());
    } else {
        lines.push(String::new());
    }
    let (mut to_create, mut to_create_folder, mut to_update, mut to_delete, mut to_move) = (0, 0, 0, 0, 0);
    let mut folder_changes = 0;
    let (mut refused, mut conflicts) = (0, 0);
    for entry in visible {
        let subject = match entry.kind {
            PlanEntryKind::CreateFolder | PlanEntryKind::DeleteFolder => format!("{}/", format_path(&entry.file)),
            PlanEntryKind::RenameFolder => format!(
                "{}/ -> {}/",
                format_path(entry.previous_file.as_deref().unwrap_or(&entry.file)),
                format_path(&entry.file)
            ),
            PlanEntryKind::Move => format!(
                "{} -> {}",
                format_path(entry.previous_file.as_deref().unwrap_or(&entry.file)),
                format_path(&entry.file)
            ),
            PlanEntryKind::Rename if entry.pending_rename.is_some() => format!(
                "{} -> {}",
                format_path(&entry.file),
                format_path(entry.pending_rename.as_deref().unwrap_or_default())
            ),
            _ => format_path(&entry.file),
        };
        lines.push(format!(
            "{LISTING_INDENT}{}",
            labelled_line(label_of(entry.kind), LABEL_WIDTH, &subject)
        ));
        if matches!(entry.resolution, PlanResolution::Refused | PlanResolution::Conflict) {
            let reason = entry
                .reason
                .as_deref()
                .unwrap_or("refused")
                .split(entry.file.as_str())
                .collect::<Vec<_>>()
                .join(&format_path(&entry.file));
            lines.push(format!(
                "{LISTING_INDENT}{}",
                remark_line(LABEL_WIDTH, &format!("! {reason}"))
            ));
            if entry.resolution == PlanResolution::Refused {
                refused += 1;
            } else {
                conflicts += 1;
            }
            continue;
        }
        if let Some(remark) = &entry.remark {
            lines.push(format!("{LISTING_INDENT}{}", remark_line(LABEL_WIDTH, remark)));
        }
        match entry.kind {
            PlanEntryKind::Create => to_create += 1,
            PlanEntryKind::CreateFolder => to_create_folder += 1,
            PlanEntryKind::RenameFolder | PlanEntryKind::DeleteFolder => folder_changes += 1,
            PlanEntryKind::Update => to_update += 1,
            PlanEntryKind::Move => to_move += 1,
            PlanEntryKind::Delete => to_delete += 1,
            PlanEntryKind::Rename => {}
        }
    }

    let mut summary = format!("{to_create} to create, {to_update} changed, {to_delete} to delete");
    if to_move > 0 {
        summary.push_str(&format!(", {to_move} to move"));
    }
    if to_create_folder > 0 {
        summary.push_str(&format!(
            ", {to_create_folder} new folder{}",
            if to_create_folder == 1 { "" } else { "s" }
        ));
    }
    if folder_changes > 0 {
        summary.push_str(&format!(
            ", {folder_changes} folder{} renamed or deleted",
            if folder_changes == 1 { "" } else { "s" }
        ));
    }
    summary.push('.');
    if conflicts > 0 || refused > 0 {
        let mut parts = Vec::new();
        if conflicts > 0 {
            parts.push(format!("{conflicts} conflict(s)"));
        }
        if refused > 0 {
            parts.push(format!("{refused} refused"));
        }
        summary.push_str(&format!(" ({})", parts.join(", ")));
    }
    lines.push(String::new());
    lines.push(summary);
    if let Some(n) = unchanged.filter(|n| *n > 0) {
        lines.push(if n == 1 {
            "1 other note matches the last pull.".into()
        } else {
            format!("{n} other notes match the last pull.")
        });
    }
    lines
}

/// `countUnchangedNotes`: tracked notes minus the non-create, non-rename,
/// non-noop entries.
pub fn count_unchanged_notes(entries: &[PlanEntry], tracked_notes: usize) -> usize {
    let touched = entries
        .iter()
        .filter(|e| {
            !matches!(
                e.kind,
                PlanEntryKind::Create
                    | PlanEntryKind::Rename
                    | PlanEntryKind::CreateFolder
                    | PlanEntryKind::RenameFolder
                    | PlanEntryKind::DeleteFolder
            ) && e.resolution != PlanResolution::Noop
        })
        .count();
    tracked_notes.saturating_sub(touched)
}
