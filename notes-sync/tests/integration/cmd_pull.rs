//! `pull`: merging remote changes into local files, resyncing, title modes,
//! and the report (plain text, no colours). Originally derived from icloud-md's tests.

use crate::common;

use common::{read, write_vault_file};

use std::collections::{HashMap, HashSet};
use std::path::Path;

use icloud_notes_sync::cmd::pull::{
    MergeStatus, PullChange, PullChangeKind as K, PullChangeRemark, PullSummary, merge_remote_change_into_local_file,
    reconcile_notes_after_resync_in, rename_for_remote_title, render_pull_report,
};
use icloud_notes_sync::vault::base::{read_base_copy, write_base_copy};
use icloud_notes_sync::vault::local::{LocalFileState, local_file_state};
use icloud_notes_sync::vault::state::{AttachmentEntry, NoteEntry, TitleMode};
use indexmap::IndexMap;

fn entry_for(file: &str) -> NoteEntry {
    NoteEntry::new(file, "1a", 100)
}

// --- merging a remote change into a local file -----------------------------------

fn merge(dir: &Path, record: &str, file: &str, remote: &str) -> MergeStatus {
    merge_remote_change_into_local_file(dir, record, file, remote, None, TitleMode::InBody).unwrap()
}

#[test]
fn clean_merge_keeps_local_half_uploadable() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let dir = tmp.path();
    write_base_copy(dir, "REC1", "line one\n\nline two\n").unwrap();
    write_vault_file(dir, "Notes/Note.md", "line one edited locally\n\nline two\n");
    assert_eq!(
        merge(dir, "REC1", "Notes/Note.md", "line one\n\nline two edited remotely\n"),
        MergeStatus::Merged
    );
    assert_eq!(
        read(dir, "Notes/Note.md"),
        "line one edited locally\n\nline two edited remotely\n"
    );
    assert_eq!(
        read_base_copy(dir, "REC1").unwrap().unwrap(),
        "line one\n\nline two edited remotely\n"
    );
    assert_eq!(
        local_file_state(dir, &entry_for("Notes/Note.md"), "REC1", TitleMode::InBody).unwrap(),
        LocalFileState::Modified
    );
}

#[test]
fn tag_only_remote_change_leaves_local_edit_uploadable() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let dir = tmp.path();
    write_base_copy(dir, "REC1", "shared text\n").unwrap();
    write_vault_file(dir, "Notes/Note.md", "shared text plus my edit\n");
    assert_eq!(
        merge(dir, "REC1", "Notes/Note.md", "shared text\n"),
        MergeStatus::Merged
    );
    assert_eq!(read(dir, "Notes/Note.md"), "shared text plus my edit\n");
    assert_eq!(read_base_copy(dir, "REC1").unwrap().unwrap(), "shared text\n");
    assert_eq!(
        local_file_state(dir, &entry_for("Notes/Note.md"), "REC1", TitleMode::InBody).unwrap(),
        LocalFileState::Modified
    );
}

#[test]
fn merge_preserves_local_only_frontmatter() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let dir = tmp.path();
    write_base_copy(dir, "REC1", "body\n").unwrap();
    write_vault_file(dir, "Notes/Note.md", "---\nkeep: me\n---\n\nbody edited\n");
    merge(dir, "REC1", "Notes/Note.md", "body\n");
    let written = read(dir, "Notes/Note.md");
    assert!(written.starts_with("---\nkeep: me\n---\n"), "{written}");
    assert!(written.ends_with("body edited\n"), "{written}");
}

#[test]
fn genuine_conflict_writes_markers_and_keeps_base() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let dir = tmp.path();
    write_base_copy(dir, "REC1", "shared line\n").unwrap();
    write_vault_file(dir, "Notes/Note.md", "shared line edited locally\n");
    assert_eq!(
        merge(dir, "REC1", "Notes/Note.md", "shared line edited remotely\n"),
        MergeStatus::Conflict
    );
    let written = read(dir, "Notes/Note.md");
    assert!(written.contains("<<<<<<< local"));
    assert!(written.contains(">>>>>>> remote"));
    assert_eq!(read_base_copy(dir, "REC1").unwrap().unwrap(), "shared line\n");
}

#[test]
fn refuses_to_merge_a_file_with_markers() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let dir = tmp.path();
    let conflicted = "<<<<<<< local\nshared line edited locally\n||||||| base\nshared line\n=======\nshared line edited remotely\n>>>>>>> remote\n";
    write_base_copy(dir, "REC1", "shared line\n").unwrap();
    write_vault_file(dir, "Notes/Note.md", conflicted);
    assert_eq!(
        merge(dir, "REC1", "Notes/Note.md", "shared line edited remotely again\n"),
        MergeStatus::UnresolvedMarkers
    );
    assert_eq!(read(dir, "Notes/Note.md"), conflicted);
    assert_eq!(read_base_copy(dir, "REC1").unwrap().unwrap(), "shared line\n");
}

const MERGE_NOTE_ID: &str = "089D915D-C76E-4F44-AB80-2190073281A3";

#[test]
fn merge_stamps_id_into_a_file_that_lost_its_envelope() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let dir = tmp.path();
    write_base_copy(dir, MERGE_NOTE_ID, "line one\n\nline two\n").unwrap();
    write_vault_file(dir, "Notes/Note.md", "line one edited locally\n\nline two\n");
    assert_eq!(
        merge(
            dir,
            MERGE_NOTE_ID,
            "Notes/Note.md",
            "line one\n\nline two edited remotely\n"
        ),
        MergeStatus::Merged
    );
    let written = read(dir, "Notes/Note.md");
    assert!(written.contains(&format!("apple-note-id: {MERGE_NOTE_ID}")));
    assert!(written.contains("line one edited locally"));
    assert_eq!(
        read_base_copy(dir, MERGE_NOTE_ID).unwrap().unwrap(),
        "line one\n\nline two edited remotely\n"
    );
}

#[test]
fn merge_keeps_an_existing_id_byte_identical() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let dir = tmp.path();
    let envelope = format!("---\napple-note-id: {MERGE_NOTE_ID}\n---\n\n");
    write_base_copy(dir, MERGE_NOTE_ID, "line one\n").unwrap();
    write_vault_file(dir, "Notes/Note.md", &format!("{envelope}line one edited locally\n"));
    merge(dir, MERGE_NOTE_ID, "Notes/Note.md", "line one\nline two\n");
    let written = read(dir, "Notes/Note.md");
    assert!(written.starts_with(&envelope));
    assert_eq!(written.matches("apple-note-id").count(), 1);
}

#[test]
fn merge_preserves_user_keys_alongside_the_id() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let dir = tmp.path();
    write_base_copy(dir, MERGE_NOTE_ID, "line one\n").unwrap();
    write_vault_file(
        dir,
        "Notes/Note.md",
        "---\ntags: [recipes]\n---\n\nline one edited locally\n",
    );
    merge(dir, MERGE_NOTE_ID, "Notes/Note.md", "line one\nline two\n");
    let written = read(dir, "Notes/Note.md");
    assert!(written.contains("tags:"));
    assert!(written.contains(&format!("apple-note-id: {MERGE_NOTE_ID}")));
}

// --- resync ------------------------------------------------------------------------

fn shared_entry(file: &str, owner: Option<&str>) -> NoteEntry {
    let mut e = entry_for(file);
    e.shared_zone_owner = owner.map(str::to_owned);
    e
}

fn seen(names: &[&str]) -> HashSet<String> {
    names.iter().map(|s| s.to_string()).collect()
}

fn resync(
    dir: &Path,
    owner: Option<&str>,
    seen: &HashSet<String>,
    notes: &mut IndexMap<String, NoteEntry>,
    attachments: &mut IndexMap<String, AttachmentEntry>,
    summary: &mut PullSummary,
) -> usize {
    reconcile_notes_after_resync_in(
        dir,
        owner,
        seen,
        notes,
        attachments,
        &mut IndexMap::new(),
        summary,
        TitleMode::InBody,
    )
    .unwrap()
}

#[test]
fn clean_absent_note_is_removed_like_a_tombstone() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let dir = tmp.path();
    write_vault_file(dir, "Notes/Gone.md", "body\n");
    write_base_copy(dir, "REC-GONE", "body\n").unwrap();
    write_vault_file(dir, "Notes/Kept.md", "kept body\n");
    write_base_copy(dir, "REC-KEPT", "kept body\n").unwrap();
    let mut notes = IndexMap::from([
        ("REC-GONE".to_string(), entry_for("Notes/Gone.md")),
        ("REC-KEPT".to_string(), entry_for("Notes/Kept.md")),
    ]);
    let mut summary = PullSummary::default();
    let removed = resync(
        dir,
        None,
        &seen(&["REC-KEPT"]),
        &mut notes,
        &mut IndexMap::new(),
        &mut summary,
    );
    assert_eq!(removed, 1);
    assert!(!notes.contains_key("REC-GONE"));
    assert!(notes.contains_key("REC-KEPT"));
    assert!(!dir.join("Notes/Gone.md").exists());
    assert!(dir.join("Notes/Kept.md").exists());
    assert_eq!(summary.removed, 1);
    assert_eq!(summary.changes, vec![PullChange::new(K::Remove, "Notes/Gone.md")]);
}

/// Deleted elsewhere but edited here: the edits are kept as a new note (no
/// id, untracked), which the next push creates.
#[test]
fn absent_note_with_local_edits_is_kept_as_a_new_note() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let dir = tmp.path();
    write_vault_file(
        dir,
        "Notes/Edited.md",
        "---\napple-note-id: REC-EDITED\n---\n\nbody plus my local edit\n",
    );
    write_base_copy(dir, "REC-EDITED", "body\n").unwrap();
    let mut notes = IndexMap::from([("REC-EDITED".to_string(), entry_for("Notes/Edited.md"))]);
    let mut summary = PullSummary::default();
    let removed = resync(dir, None, &seen(&[]), &mut notes, &mut IndexMap::new(), &mut summary);
    assert_eq!(removed, 1);
    assert!(!notes.contains_key("REC-EDITED"));
    assert_eq!(read(dir, "Notes/Edited.md"), "body plus my local edit\n");
    assert!(summary.conflicts.is_empty());
    assert!(summary.notices[0].message.contains("kept as a new note"));
}

#[test]
fn reconciliation_is_scoped_to_one_zone() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let dir = tmp.path();
    for (file, rec, body) in [
        ("Notes/Private.md", "REC-PRIVATE", "private body\n"),
        ("Notes/SharedA.md", "REC-SHARED-A", "shared body a\n"),
        ("Notes/SharedB.md", "REC-SHARED-B", "shared body b\n"),
    ] {
        write_vault_file(dir, file, body);
        write_base_copy(dir, rec, body).unwrap();
    }
    let mut notes = IndexMap::from([
        ("REC-PRIVATE".to_string(), shared_entry("Notes/Private.md", None)),
        (
            "REC-SHARED-A".to_string(),
            shared_entry("Notes/SharedA.md", Some("_ownerA")),
        ),
        (
            "REC-SHARED-B".to_string(),
            shared_entry("Notes/SharedB.md", Some("_ownerB")),
        ),
    ]);
    let mut summary = PullSummary::default();
    let removed = resync(
        dir,
        Some("_ownerA"),
        &seen(&[]),
        &mut notes,
        &mut IndexMap::new(),
        &mut summary,
    );
    assert_eq!(removed, 1);
    assert!(!notes.contains_key("REC-SHARED-A"));
    assert!(notes.contains_key("REC-PRIVATE"));
    assert!(notes.contains_key("REC-SHARED-B"));
    assert!(dir.join("Notes/Private.md").exists());
    assert!(dir.join("Notes/SharedB.md").exists());
}

#[test]
fn present_under_another_record_type_is_not_deleted() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let dir = tmp.path();
    write_vault_file(dir, "Notes/Locked.md", "locked body\n");
    write_base_copy(dir, "REC-LOCKED", "locked body\n").unwrap();
    let mut notes = IndexMap::from([("REC-LOCKED".to_string(), entry_for("Notes/Locked.md"))]);
    let mut summary = PullSummary::default();
    let removed = resync(
        dir,
        None,
        &seen(&["REC-LOCKED"]),
        &mut notes,
        &mut IndexMap::new(),
        &mut summary,
    );
    assert_eq!(removed, 0);
    assert!(notes.contains_key("REC-LOCKED"));
    assert!(dir.join("Notes/Locked.md").exists());
    assert!(summary.changes.is_empty());
}

#[test]
fn reconciled_deletion_drops_attachment_tracking_and_files() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let dir = tmp.path();
    write_vault_file(dir, "Notes/WithAttachment.md", "body\n");
    write_base_copy(dir, "REC-NOTE", "body\n").unwrap();
    write_vault_file(dir, "Notes/attachments/pic.png", "png-bytes");
    let mut notes = IndexMap::from([("REC-NOTE".to_string(), entry_for("Notes/WithAttachment.md"))]);
    let mut attachments = IndexMap::from([(
        "REC-ATTACHMENT".to_string(),
        AttachmentEntry {
            file: "Notes/attachments/pic.png".into(),
            media_record_name: "REC-MEDIA".into(),
            media_file_checksum: "checksum".into(),
            note_record_name: "REC-NOTE".into(),
        },
    )]);
    let mut summary = PullSummary::default();
    let removed = resync(dir, None, &seen(&[]), &mut notes, &mut attachments, &mut summary);
    assert_eq!(removed, 1);
    assert!(!attachments.contains_key("REC-ATTACHMENT"));
    assert!(!dir.join("Notes/attachments/pic.png").exists());
}

// --- title modes --------------------------------------------------------------------

fn vault() -> icloud_session::temp::TempDir {
    let tmp = icloud_session::temp::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("Notes")).unwrap();
    tmp
}

fn used(files: &[&str]) -> HashMap<String, HashSet<String>> {
    let mut map: HashMap<String, HashSet<String>> = HashMap::new();
    for file in files {
        let (dir, name) = file.rsplit_once('/').unwrap();
        map.entry(dir.to_owned()).or_default().insert(name.to_owned());
    }
    map
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn rename(
    dir: &Path,
    file: &str,
    title: &str,
    mode: TitleMode,
    used: &mut HashMap<String, HashSet<String>>,
    on_disk: bool,
) -> String {
    rename_for_remote_title(dir, file, title, mode, used, on_disk).unwrap()
}

#[test]
fn remote_retitle_renames_the_file() {
    let tmp = vault();
    let dir = tmp.path();
    write_vault_file(dir, "Notes/Shopping list.md", "Milk");
    let file = rename(
        dir,
        "Notes/Shopping list.md",
        "Groceries",
        TitleMode::Filename,
        &mut used(&["Notes/Shopping list.md"]),
        true,
    );
    assert_eq!(file, "Notes/Groceries.md");
    assert_eq!(names_in(&dir.join("Notes")), vec!["Groceries.md"]);
    assert_eq!(read(dir, &file), "Milk");
}

/// What is at the wanted name and the check before the rename doesn't see
/// (here a symbolic link to nowhere; a file delivered in between is the
/// same to the rename) is not replaced: the note takes the next name.
#[test]
fn remote_retitle_never_replaces_what_is_at_the_name() {
    let tmp = vault();
    let dir = tmp.path();
    write_vault_file(dir, "Notes/Shopping list.md", "Milk");
    std::os::unix::fs::symlink("nowhere", dir.join("Notes/Groceries.md")).unwrap();
    let file = rename(
        dir,
        "Notes/Shopping list.md",
        "Groceries",
        TitleMode::Filename,
        &mut used(&["Notes/Shopping list.md"]),
        true,
    );
    assert_eq!(file, "Notes/Groceries 2.md");
    assert_eq!(read(dir, &file), "Milk");
    let link = std::fs::symlink_metadata(dir.join("Notes/Groceries.md")).unwrap();
    assert!(link.file_type().is_symlink());
}

#[test]
fn file_already_carrying_title_is_left_alone() {
    let tmp = vault();
    let dir = tmp.path();
    write_vault_file(dir, "Notes/Groceries.md", "Milk");
    let file = rename(
        dir,
        "Notes/Groceries.md",
        "Groceries",
        TitleMode::Filename,
        &mut used(&["Notes/Groceries.md"]),
        true,
    );
    assert_eq!(file, "Notes/Groceries.md");
}

#[test]
fn uniquified_name_is_not_walked_up() {
    let tmp = vault();
    let dir = tmp.path();
    write_vault_file(dir, "Notes/Groceries.md", "Other note");
    write_vault_file(dir, "Notes/Groceries 2.md", "Milk");
    let file = rename(
        dir,
        "Notes/Groceries 2.md",
        "Groceries",
        TitleMode::Filename,
        &mut used(&["Notes/Groceries.md", "Notes/Groceries 2.md"]),
        true,
    );
    assert_eq!(file, "Notes/Groceries 2.md");
}

#[test]
fn rename_never_lands_on_an_untracked_file() {
    let tmp = vault();
    let dir = tmp.path();
    write_vault_file(dir, "Notes/Shopping list.md", "Milk");
    write_vault_file(dir, "Notes/Groceries.md", "MINE, UNTRACKED");
    let file = rename(
        dir,
        "Notes/Shopping list.md",
        "Groceries",
        TitleMode::Filename,
        &mut used(&["Notes/Shopping list.md"]),
        true,
    );
    assert_eq!(file, "Notes/Groceries 2.md");
    assert_eq!(read(dir, "Notes/Groceries.md"), "MINE, UNTRACKED");
    assert_eq!(read(dir, &file), "Milk");
}

#[test]
fn homoglyph_spelling_is_used() {
    let tmp = vault();
    let dir = tmp.path();
    write_vault_file(dir, "Notes/Old.md", "Body");
    let file = rename(
        dir,
        "Notes/Old.md",
        "Pat/Alex: notes",
        TitleMode::Filename,
        &mut used(&["Notes/Old.md"]),
        true,
    );
    assert_eq!(file, "Notes/Pat⁄Alex꞉ notes.md");
    assert_eq!(read(dir, &file), "Body");
}

#[test]
fn missing_file_placed_at_new_name_without_rename() {
    let tmp = vault();
    let dir = tmp.path();
    let file = rename(
        dir,
        "Notes/Shopping list.md",
        "Groceries",
        TitleMode::Filename,
        &mut used(&["Notes/Shopping list.md"]),
        false,
    );
    assert_eq!(file, "Notes/Groceries.md");
    assert!(names_in(&dir.join("Notes")).is_empty());
}

#[test]
fn in_body_vault_never_renames() {
    let tmp = vault();
    let dir = tmp.path();
    write_vault_file(dir, "Notes/Shopping list.md", "Groceries\n\nMilk");
    let file = rename(
        dir,
        "Notes/Shopping list.md",
        "Groceries",
        TitleMode::InBody,
        &mut used(&["Notes/Shopping list.md"]),
        true,
    );
    assert_eq!(file, "Notes/Shopping list.md");
    assert_eq!(names_in(&dir.join("Notes")), vec!["Shopping list.md"]);
}

#[test]
fn freed_name_is_available_to_the_next_note() {
    let tmp = vault();
    let dir = tmp.path();
    write_vault_file(dir, "Notes/A.md", "first");
    write_vault_file(dir, "Notes/B.md", "second");
    let mut u = used(&["Notes/A.md", "Notes/B.md"]);
    let first = rename(dir, "Notes/A.md", "C", TitleMode::Filename, &mut u, true);
    let second = rename(dir, "Notes/B.md", "A", TitleMode::Filename, &mut u, true);
    assert_eq!(first, "Notes/C.md");
    assert_eq!(second, "Notes/A.md");
    assert_eq!(read(dir, "Notes/A.md"), "second");
    assert_eq!(read(dir, "Notes/C.md"), "first");
}

// --- the report -----------------------------------------------------------------------

fn id(f: &str) -> String {
    f.to_owned()
}

fn change(kind: K, file: &str) -> PullChange {
    PullChange::new(kind, file)
}

fn remark(tone: &str, message: &str) -> PullChangeRemark {
    PullChangeRemark {
        tone: tone.into(),
        message: message.into(),
    }
}

fn with_remarks(mut c: PullChange, remarks: Vec<PullChangeRemark>) -> PullChange {
    c.remarks = Some(remarks);
    c
}

#[test]
fn report_says_already_up_to_date() {
    assert_eq!(
        render_pull_report(&PullSummary::default(), &id),
        vec!["Already up to date."]
    );
}

#[test]
fn report_wraps_changelist_with_heading_and_tally() {
    let mut moved = change(K::Move, "Recipes/Pie.md");
    moved.previous_file = Some("Pie.md".into());
    let summary = PullSummary {
        added: 1,
        updated: 1,
        removed: 1,
        changes: vec![
            change(K::Add, "New.md"),
            change(K::Update, "Edited.md"),
            change(K::Remove, "Gone.md"),
            moved,
        ],
        ..Default::default()
    };
    assert_eq!(
        render_pull_report(&summary, &id),
        vec![
            "Changes pulled from iCloud:",
            "",
            "        new file:  New.md",
            "        modified:  Edited.md",
            "        deleted:   Gone.md",
            "        moved:     Pie.md -> Recipes/Pie.md",
            "",
            "1 added, 1 updated, 0 auto-merged, 1 deleted, 1 moved.",
        ]
    );
}

#[test]
fn report_indents_remarks_under_subject() {
    let summary = PullSummary {
        merged: 1,
        conflicts: vec!["Torn.md: merged with conflict markers - resolve manually".into()],
        changes: vec![
            change(K::Merge, "Clean.md"),
            with_remarks(
                change(K::Merge, "Torn.md"),
                vec![remark("conflict", "merged with conflict markers - resolve manually")],
            ),
        ],
        ..Default::default()
    };
    assert_eq!(
        render_pull_report(&summary, &id),
        vec![
            "Changes pulled from iCloud:",
            "",
            "        merged:    Clean.md",
            "        merged:    Torn.md",
            "                   ! merged with conflict markers - resolve manually",
            "",
            "0 added, 0 updated, 1 auto-merged, 0 deleted. (1 conflict(s))",
        ]
    );
}

#[test]
fn report_tallies_untracked_and_read_only() {
    let summary = PullSummary {
        added: 1,
        unpublishable: 1,
        dropped_unsyncable: 1,
        attachments_downloaded: 2,
        changes: vec![
            with_remarks(
                change(K::Add, "Scanned.md"),
                vec![remark(
                    "unsyncable",
                    "read-only: which of its text its formatting is for can't be told",
                )],
            ),
            with_remarks(
                change(K::Untrack, "Broken.md"),
                vec![remark(
                    "unsyncable",
                    "no longer syncable remotely (missing text data) - local copy left in place",
                )],
            ),
        ],
        ..Default::default()
    };
    assert_eq!(
        render_pull_report(&summary, &id),
        vec![
            "Changes pulled from iCloud:",
            "",
            "        new file:  Scanned.md",
            "                   ! read-only: which of its text its formatting is for can't be told",
            "        untracked: Broken.md",
            "                   ! no longer syncable remotely (missing text data) - local copy left in place",
            "",
            "1 added, 0 updated, 0 auto-merged, 0 deleted, 1 untracked, 2 attachment(s) downloaded. (1 read-only)",
        ]
    );
}

#[test]
fn report_formats_both_halves_of_a_move() {
    let mut moved = change(K::Move, "Recipes/Pie.md");
    moved.previous_file = Some("Pie.md".into());
    let summary = PullSummary {
        changes: vec![moved],
        ..Default::default()
    };
    let lines = render_pull_report(&summary, &|f| format!("../{f}"));
    assert!(
        lines[2].ends_with("moved:     ../Pie.md -> ../Recipes/Pie.md"),
        "{lines:?}"
    );
}

#[test]
fn report_shows_retitle_as_old_to_new() {
    let mut updated = change(K::Update, "Notes/Groceries.md");
    updated.previous_file = Some("Notes/Shopping list.md".into());
    let summary = PullSummary {
        updated: 1,
        changes: vec![updated],
        ..Default::default()
    };
    assert_eq!(
        render_pull_report(&summary, &id),
        vec![
            "Changes pulled from iCloud:",
            "",
            "        modified:  Notes/Shopping list.md -> Notes/Groceries.md",
            "",
            "0 added, 1 updated, 0 auto-merged, 0 deleted.",
        ]
    );
}

#[test]
fn report_renders_note_remarks_unmarked() {
    let summary = PullSummary {
        added: 1,
        changes: vec![with_remarks(
            change(K::Add, "Notes/Untitled.md"),
            vec![remark(
                "note",
                "title kept in apple-note-title: the title starts with a dot",
            )],
        )],
        ..Default::default()
    };
    assert_eq!(
        render_pull_report(&summary, &id),
        vec![
            "Changes pulled from iCloud:",
            "",
            "        new file:  Notes/Untitled.md",
            "                     title kept in apple-note-title: the title starts with a dot",
            "",
            "1 added, 0 updated, 0 auto-merged, 0 deleted.",
        ]
    );
}

/// A merge whose file can't be written whole (here a file size limit, as on
/// a full disk) leaves the note as it was, not truncated for push to upload.
#[test]
fn a_merge_that_cannot_be_written_whole_leaves_the_note_as_it_was() {
    let local = format!("{}\n\nline two\n", "line one edited locally ".repeat(40));
    if let Some(dir) = std::env::var_os(common::LIMITED_VAULT_ENV) {
        let remote = format!("{}\n\nline two edited remotely\n", "line one ".repeat(40));
        let result = merge_remote_change_into_local_file(
            Path::new(&dir),
            "REC1",
            "Notes/Note.md",
            &remote,
            None,
            TitleMode::InBody,
        );
        assert!(result.is_err(), "the write was meant to fail");
        return;
    }
    let tmp = icloud_session::temp::tempdir().unwrap();
    let dir = tmp.path();
    write_base_copy(dir, "REC1", &format!("{}\n\nline two\n", "line one ".repeat(40))).unwrap();
    write_vault_file(dir, "Notes/Note.md", &local);
    common::run_with_file_size_limit(
        "cmd_pull::a_merge_that_cannot_be_written_whole_leaves_the_note_as_it_was",
        dir,
    );
    assert_eq!(read(dir, "Notes/Note.md"), local);
}

// --- metadata-only remote updates -----------------------------------------------------

/// Apple devices routinely re-save a note's metadata (e.g. adding `parent`,
/// `AttachmentViewType`, or moving folders), bumping `recordChangeTag` without
/// changing `TextDataEncrypted`. Because `push` stores the user's unescaped
/// Markdown in `base/` while `md::render` escapes literal `~` and `` ` ``,
/// pulling or pushing across a metadata-only save must neither rewrite a clean
/// file with `\~` / `` \` `` nor inject diff3 conflict markers into a dirty one.
#[test]
fn metadata_only_remote_change_preserves_unescaped_clean_file_and_avoids_dirty_conflicts() {
    use std::sync::Arc;

    use icloud_notes_sync::cmd::NoProgress;
    use icloud_notes_sync::cmd::pull::run_pull_with;
    use icloud_notes_sync::cmd::push::{PushOptions, run_push_with};
    use icloud_notes_sync::vault::state::read_clone_state;
    use serde_json::json;

    use crate::cmd_push_attach::{NOTE, NOTE_FILE, Server, cloned_vault, serve};

    let dir = icloud_session::temp::tempdir().unwrap();
    let vault = cloned_vault(dir.path());
    let server = Arc::new(Server::with_note());

    // Push user Markdown containing literal `~` and backticks.
    let authored = "Test Note\n\nTarget ~150 grams and run `cargo test` daily.\n";
    let with_id = format!("---\napple-note-id: {NOTE}\n---\n\n{authored}");
    std::fs::write(vault.join(NOTE_FILE), &with_id).unwrap();
    let pushed = run_push_with(&serve(&server), &vault, &mut |_| {}, &PushOptions::default()).unwrap();
    assert_eq!(pushed.pushed, Some(1), "{pushed:?}");
    assert_eq!(read(&vault, NOTE_FILE), with_id);

    // 1. Clean file + metadata-only remote save (recordChangeTag bumped, same TextDataEncrypted).
    {
        let mut records = server.records.lock().unwrap();
        records[0]["recordChangeTag"] = json!("meta-1");
        records[0]["fields"]["PaperStyleType"] = json!({ "value": 0, "type": "INT64" });
    }
    let pulled = run_pull_with(&serve(&server), &vault, &mut NoProgress, &mut |_| {}).unwrap();
    assert_eq!((pulled.updated, pulled.merged), (0, 0), "{pulled:?}");
    assert!(pulled.conflicts.is_empty(), "{pulled:?}");
    assert_eq!(read(&vault, NOTE_FILE), with_id);
    let st = read_clone_state(&vault).unwrap().unwrap();
    assert_eq!(st.notes[NOTE].record_change_tag, "meta-1");
    assert_eq!(
        local_file_state(&vault, &st.notes[NOTE], NOTE, TitleMode::InBody).unwrap(),
        LocalFileState::Clean
    );

    // 2. Dirty file editing the line with `~` and `` ` `` + another metadata-only remote save.
    let edited = "---\napple-note-id: 03667d1d-eee8-4e98-82fb-8c5cd02fd9d1\n---\n\nTest Note\n\nTarget ~160 grams and run `cargo test --all` daily.\n";
    std::fs::write(vault.join(NOTE_FILE), edited).unwrap();
    server.records.lock().unwrap()[0]["recordChangeTag"] = json!("meta-2");

    let pulled = run_pull_with(&serve(&server), &vault, &mut NoProgress, &mut |_| {}).unwrap();
    assert_eq!((pulled.updated, pulled.merged), (0, 0), "{pulled:?}");
    assert!(pulled.conflicts.is_empty(), "{pulled:?}");
    assert_eq!(read(&vault, NOTE_FILE), edited);
    assert!(!read(&vault, NOTE_FILE).contains("<<<<<<<"));
    assert_eq!(
        read_clone_state(&vault).unwrap().unwrap().notes[NOTE].record_change_tag,
        "meta-2"
    );

    // 3. Push a dirty file across a metadata-only remote save (even with no history snapshot).
    let _ = std::fs::remove_dir_all(vault.join(".icloud-notes/history"));
    server.records.lock().unwrap()[0]["recordChangeTag"] = json!("meta-3");
    let pushed = run_push_with(&serve(&server), &vault, &mut |_| {}, &PushOptions::default()).unwrap();
    assert_eq!(pushed.pushed, Some(1), "{pushed:?}");
    assert!(pushed.failures().is_empty(), "{pushed:?}");
    assert_eq!(read(&vault, NOTE_FILE), edited);
    let (remote_text, _) = server.note_text(NOTE);
    assert!(
        remote_text.contains("~160") && remote_text.contains("`cargo test --all`"),
        "{remote_text}"
    );
}

/// A real remote edit still pulls and updates normally, and a metadata-only
/// folder move still relocates the file without rewriting its Markdown.
#[test]
fn metadata_only_folder_move_relocates_without_escaping_and_real_edits_still_pull() {
    use std::sync::Arc;

    use icloud_notes_sync::cmd::NoProgress;
    use icloud_notes_sync::cmd::pull::{PullChangeKind, run_pull_with};
    use icloud_notes_sync::cmd::push::{PushOptions, run_push_with};
    use icloud_notes_sync::doc::document::{
        ApplyTextEditOptions, apply_text_edit, encode_note_document, parse_note_document,
    };
    use icloud_notes_sync::doc::text::{compress_note_document, decompress_note_document};
    use icloud_notes_sync::js::{base64_decode, base64_encode};
    use serde_json::json;

    use crate::cmd_push_attach::{NOTE, NOTE_FILE, Server, cloned_vault, reference, serve};

    let dir = icloud_session::temp::tempdir().unwrap();
    let vault = cloned_vault(dir.path());
    let server = Arc::new(Server::with_note());

    let with_id = format!("---\napple-note-id: {NOTE}\n---\n\nTest Note\n\nAbout ~200 and `ls`.\n");
    std::fs::write(vault.join(NOTE_FILE), &with_id).unwrap();
    assert_eq!(
        run_push_with(&serve(&server), &vault, &mut |_| {}, &PushOptions::default())
            .unwrap()
            .pushed,
        Some(1)
    );

    // Move note into a remote folder without changing its text.
    {
        let mut records = server.records.lock().unwrap();
        records.push(json!({
            "recordName": "FOLDER-WORK",
            "recordType": "Folder",
            "recordChangeTag": "f1",
            "fields": {
                "TitleEncrypted": { "value": base64_encode(b"Work"), "type": "ENCRYPTED_BYTES" },
            },
        }));
        records[0]["recordChangeTag"] = json!("moved-1");
        records[0]["fields"]["Folder"] = json!({ "value": reference("FOLDER-WORK"), "type": "REFERENCE" });
        records[0]["fields"]["Folders"] = json!({ "value": [reference("FOLDER-WORK")], "type": "REFERENCE_LIST" });
    }
    let pulled = run_pull_with(&serve(&server), &vault, &mut NoProgress, &mut |_| {}).unwrap();
    assert_eq!(pulled.updated, 0, "{pulled:?}");
    assert!(
        pulled
            .changes
            .iter()
            .any(|c| c.kind == PullChangeKind::Move && c.file == "Work/Test Note.md"),
        "{pulled:?}"
    );
    assert_eq!(read(&vault, "Work/Test Note.md"), with_id);

    // Now make a genuine remote text edit and verify pull still applies it.
    {
        let mut records = server.records.lock().unwrap();
        let tde = records[0]["fields"]["TextDataEncrypted"]["value"].as_str().unwrap();
        let mut doc = parse_note_document(&decompress_note_document(&base64_decode(tde)).unwrap()).unwrap();
        let edited = doc.text.replace("~200", "~250");
        apply_text_edit(&mut doc, &edited, &ApplyTextEditOptions { replica_id: [0xee; 16] }).unwrap();
        records[0]["fields"]["TextDataEncrypted"]["value"] = json!(base64_encode(&compress_note_document(
            &encode_note_document(&doc).unwrap()
        )));
        records[0]["recordChangeTag"] = json!("edited-2");
    }
    let pulled = run_pull_with(&serve(&server), &vault, &mut NoProgress, &mut |_| {}).unwrap();
    assert_eq!(pulled.updated, 1, "{pulled:?}");
    assert!(read(&vault, "Work/Test Note.md").contains("250"));
}
