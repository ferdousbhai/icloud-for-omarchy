//! `push`. Originally derived from icloud-md's tests.

use crate::common;

use common::{no_network, read, write_vault_file};

use std::path::Path;

use icloud_notes_sync::cmd::Error;
use icloud_notes_sync::cmd::plan::{PlanEntry, PlanEntryKind, PlanResolution};
use icloud_notes_sync::cmd::push::{
    BuildPushPlanResult, FolderRename, PushOptions, apply_remote_merge, build_push_plan, local_changes,
    merge_remote_change, plan_folder_dir_changes, run_push_with,
};
use icloud_notes_sync::vault::base::{read_base_copy, write_base_copy};
use icloud_notes_sync::vault::local::{LocalFileState, local_file_state};
use icloud_notes_sync::vault::state::{
    AttachmentEntry, CloneState, FolderEntry, NoteEntry, SharerHomeEntry, TableAttachmentEntry, TitleMode,
};
use indexmap::IndexMap;

/// Writes the state, and every folder directory it names, as a pull leaves
/// them (a folder directory missing is one deleted here).
fn write_clone_state(dir: &Path, state: &CloneState) -> Result<(), icloud_notes_sync::cmd::Error> {
    icloud_notes_sync::vault::state::write_clone_state(dir, state)?;
    let index =
        icloud_notes_sync::vault::layout::state_dir_index(icloud_notes_sync::vault::layout::PreviousLayout::of(state));
    for folder_dir in index.keys() {
        std::fs::create_dir_all(dir.join(folder_dir)).unwrap();
    }
    Ok(())
}

/// A folder-layout vault: "Notes", "Recipes", and a sharer ("Pat") with one
/// shared folder.
fn state() -> CloneState {
    let mut folders = IndexMap::new();
    folders.insert("DefaultFolder-CloudKit".to_owned(), FolderEntry::new("Notes", "Notes"));
    folders.insert("F-RECIPES".to_owned(), FolderEntry::new("Recipes", "Recipes"));
    let mut shared = FolderEntry::new("Shared Recipes", "Shared Recipes");
    shared.shared_zone_owner = Some("_owner1".into());
    folders.insert("F-SHARED".to_owned(), shared);
    let mut homes = IndexMap::new();
    homes.insert(
        "_owner1".to_owned(),
        SharerHomeEntry {
            name: "Pat".into(),
            dir_name: "Pat".into(),
        },
    );
    let mut notes = IndexMap::new();
    let mut rec1 = NoteEntry::new("Notes/Tracked.md", "1a", 100);
    rec1.folder_record_name = Some("DefaultFolder-CloudKit".into());
    notes.insert("REC1".to_owned(), rec1);
    CloneState {
        sync_token: Some("token".into()),
        folders: Some(folders),
        sharer_homes: Some(homes),
        notes,
        ..Default::default()
    }
}

fn empty_state() -> CloneState {
    CloneState {
        notes: IndexMap::new(),
        ..state()
    }
}

fn empty_state_with_shared_permission(permission: &str) -> CloneState {
    let mut s = empty_state();
    s.folders.as_mut().unwrap()["F-SHARED"].permission = Some(permission.into());
    s
}

fn shared_note(file: &str, folder: Option<&str>) -> NoteEntry {
    let mut e = NoteEntry::new(file, "1a", 100);
    e.folder_record_name = folder.map(Into::into);
    e.shared_zone_owner = Some("_owner1".into());
    e
}

fn with_notes(mut s: CloneState, notes: Vec<(&str, NoteEntry)>) -> CloneState {
    s.notes = notes.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    s
}

fn plan(dir: &Path) -> BuildPushPlanResult {
    match build_push_plan(&no_network(), dir, &mut |_| {}) {
        Ok(p) => p,
        Err(e) => panic!("plan failed: {e}"),
    }
}

fn plan_entries(dir: &Path) -> Vec<PlanEntry> {
    plan(dir).entries.into_iter().map(|e| e.entry).collect()
}

fn plan_err(dir: &Path) -> Error {
    match build_push_plan(&no_network(), dir, &mut |_| {}) {
        Ok(_) => panic!("expected the plan to fail"),
        Err(e) => e,
    }
}

fn assert_unbound(dir: &Path) {
    let err = plan_err(dir);
    assert!(
        matches!(err, Error::UnboundAccount { .. }),
        "expected UnboundAccount, got {err:?}"
    );
}

fn reason(e: &PlanEntry) -> &str {
    e.reason.as_deref().unwrap_or("")
}

#[test]
fn refuses_when_theres_no_cloned_state() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(plan_err(dir.path()), Error::NotClonedDirectory { .. }));
}

#[test]
fn untracked_md_in_known_folder_is_a_create_candidate_reaching_network() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &state()).unwrap();
    write_vault_file(dir.path(), "Recipes/New Note.md", "Hello");
    assert_unbound(dir.path());
}

/// A note at the top level of the vault goes in the default folder, as one
/// made outside any folder does in Notes.
#[test]
fn loose_top_level_md_is_a_create_candidate_reaching_network() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &empty_state()).unwrap();
    write_vault_file(dir.path(), "Loose.md", "Hello");
    assert_unbound(dir.path());
}

#[test]
fn md_in_unknown_directory_is_a_real_change() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &empty_state()).unwrap();
    write_vault_file(dir.path(), "Brand New Folder/Note.md", "Hello");
    assert_unbound(dir.path());
}

#[test]
fn refuses_md_loose_at_top_of_sharer_home() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &empty_state()).unwrap();
    write_vault_file(dir.path(), "Pat/Loose.md", "Hello");
    let entries = plan_entries(dir.path());
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, PlanEntryKind::Create);
    assert_eq!(entries[0].resolution, PlanResolution::Refused);
    assert!(reason(&entries[0]).contains("loose at the top of a sharer's area"));
}

#[test]
fn new_md_inside_shared_folder_is_a_create_candidate() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &empty_state()).unwrap();
    write_vault_file(dir.path(), "Pat/Shared Recipes/Mine.md", "Hello");
    assert_unbound(dir.path());
}

#[test]
fn refuses_new_md_in_read_only_shared_folder() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &empty_state_with_shared_permission("READ_ONLY")).unwrap();
    write_vault_file(dir.path(), "Pat/Shared Recipes/Mine.md", "Hello");
    let entries = plan_entries(dir.path());
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].resolution, PlanResolution::Refused);
    assert!(reason(&entries[0]).contains("read access"));
}

#[test]
fn refuses_edit_in_read_only_shared_folder() {
    let dir = tempfile::tempdir().unwrap();
    let s = with_notes(
        empty_state_with_shared_permission("READ_ONLY"),
        vec![("SH1", shared_note("Pat/Shared Recipes/Theirs.md", Some("F-SHARED")))],
    );
    write_clone_state(dir.path(), &s).unwrap();
    write_base_copy(dir.path(), "SH1", "Hello").unwrap();
    write_vault_file(dir.path(), "Pat/Shared Recipes/Theirs.md", "Hello edited");
    let entries = plan_entries(dir.path());
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, PlanEntryKind::Update);
    assert_eq!(entries[0].resolution, PlanResolution::Refused);
    assert!(reason(&entries[0]).contains("read-only for you"));
}

#[test]
fn edit_in_writable_shared_folder_reaches_network() {
    let dir = tempfile::tempdir().unwrap();
    let s = with_notes(
        empty_state_with_shared_permission("READ_WRITE"),
        vec![("SH1", shared_note("Pat/Shared Recipes/Theirs.md", Some("F-SHARED")))],
    );
    write_clone_state(dir.path(), &s).unwrap();
    write_base_copy(dir.path(), "SH1", "Hello").unwrap();
    write_vault_file(dir.path(), "Pat/Shared Recipes/Theirs.md", "Hello edited");
    assert_unbound(dir.path());
}

#[test]
fn refuses_edit_to_individually_shared_note() {
    let dir = tempfile::tempdir().unwrap();
    let s = with_notes(empty_state(), vec![("LOOSE1", shared_note("Pat/Travel List.md", None))]);
    write_clone_state(dir.path(), &s).unwrap();
    write_base_copy(dir.path(), "LOOSE1", "Hello").unwrap();
    write_vault_file(dir.path(), "Pat/Travel List.md", "Hello edited");
    let entries = plan_entries(dir.path());
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].resolution, PlanResolution::Refused);
    assert!(reason(&entries[0]).contains("individually-shared"));
}

fn keyed_loose_state(frontmatter_title: Option<&str>) -> CloneState {
    let mut e = shared_note("Pat/Untitled.md", None);
    e.frontmatter_title = frontmatter_title.map(Into::into);
    let mut s = with_notes(empty_state(), vec![("LOOSE1", e)]);
    s.title_mode = Some(TitleMode::Filename);
    s
}

#[test]
fn recorded_apple_note_title_reads_as_synced() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &keyed_loose_state(Some("Restaurants "))).unwrap();
    write_base_copy(dir.path(), "LOOSE1", "Hello").unwrap();
    write_vault_file(
        dir.path(),
        "Pat/Untitled.md",
        "---\napple-note-id: LOOSE1\napple-note-title: \"Restaurants \"\n---\n\nHello",
    );
    assert!(plan_entries(dir.path()).is_empty());
}

#[test]
fn refuses_genuine_retitle_via_key_of_individually_shared_note() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &keyed_loose_state(Some("Restaurants "))).unwrap();
    write_base_copy(dir.path(), "LOOSE1", "Hello").unwrap();
    write_vault_file(
        dir.path(),
        "Pat/Untitled.md",
        "---\napple-note-id: LOOSE1\napple-note-title: \"A new name \"\n---\n\nHello",
    );
    let entries = plan_entries(dir.path());
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].resolution, PlanResolution::Refused);
    assert!(reason(&entries[0]).contains("individually-shared"));
}

#[test]
fn defers_title_only_refusal_to_live_record_when_state_predates_frontmatter_title() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &keyed_loose_state(None)).unwrap();
    write_base_copy(dir.path(), "LOOSE1", "Hello").unwrap();
    write_vault_file(
        dir.path(),
        "Pat/Untitled.md",
        "---\napple-note-id: LOOSE1\napple-note-title: \"Restaurants \"\n---\n\nHello",
    );
    assert_unbound(dir.path());
}

#[test]
fn refuses_locally_deleted_shared_note_without_network() {
    let dir = tempfile::tempdir().unwrap();
    let s = with_notes(
        empty_state(),
        vec![("SH1", shared_note("Pat/Shared Recipes/Theirs.md", Some("F-SHARED")))],
    );
    write_clone_state(dir.path(), &s).unwrap();
    let entries = plan_entries(dir.path());
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, PlanEntryKind::Delete);
    assert_eq!(entries[0].resolution, PlanResolution::Refused);
    assert!(reason(&entries[0]).contains("deleting notes shared by someone else isn't supported"));
    assert!(reason(&entries[0]).contains("icloud notes revert"));
}

/// Emptying a file asks for the note's deletion, as deleting the file does:
/// in a shared folder that can be written to it is refused the same way,
/// and never looked up in this account's own zone (where it isn't) and
/// dropped as "already deleted remotely".
#[test]
fn refuses_emptied_note_in_writable_shared_folder_without_network() {
    let dir = tempfile::tempdir().unwrap();
    let s = with_notes(
        empty_state_with_shared_permission("READ_WRITE"),
        vec![("SH1", shared_note("Pat/Shared Recipes/Theirs.md", Some("F-SHARED")))],
    );
    write_clone_state(dir.path(), &s).unwrap();
    write_base_copy(dir.path(), "SH1", "Hello").unwrap();
    write_vault_file(dir.path(), "Pat/Shared Recipes/Theirs.md", "");
    let entries = plan_entries(dir.path());
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, PlanEntryKind::Delete);
    assert_eq!(entries[0].resolution, PlanResolution::Refused);
    assert!(reason(&entries[0]).contains("deleting notes shared by someone else isn't supported"));
}

#[test]
fn pairs_renamed_shared_note_into_refused_move() {
    let dir = tempfile::tempdir().unwrap();
    let s = with_notes(
        empty_state(),
        vec![("SH1", shared_note("Pat/Shared Recipes/Theirs.md", Some("F-SHARED")))],
    );
    write_clone_state(dir.path(), &s).unwrap();
    write_base_copy(dir.path(), "SH1", "Hello").unwrap();
    write_vault_file(dir.path(), "Pat/Shared Recipes/Renamed.md", "Hello");
    let entries = plan_entries(dir.path());
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, PlanEntryKind::Move);
    assert_eq!(entries[0].resolution, PlanResolution::Refused);
    assert_eq!(
        entries[0].previous_file.as_deref(),
        Some("Pat/Shared Recipes/Theirs.md")
    );
    assert!(reason(&entries[0]).contains("renaming or moving notes shared by someone else"));
}

#[test]
fn refuses_empty_untracked_file_locally() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &empty_state()).unwrap();
    write_vault_file(dir.path(), "Notes/Empty.md", "");
    let entries: Vec<_> = plan_entries(dir.path());
    let json = serde_json::to_value(&entries).unwrap();
    assert_eq!(
        json,
        serde_json::json!([{"kind": "create", "file": "Notes/Empty.md", "resolution": "refused", "reason": "the file is empty - nothing to create"}])
    );
}

#[test]
fn refuses_untracked_file_with_conflict_markers() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &empty_state()).unwrap();
    write_vault_file(
        dir.path(),
        "Notes/Conflicted.md",
        "a\n<<<<<<< local\nb\n=======\nc\n>>>>>>> remote\n",
    );
    let entries = plan_entries(dir.path());
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, PlanEntryKind::Create);
    assert_eq!(entries[0].resolution, PlanResolution::Refused);
    assert!(reason(&entries[0]).contains("conflict markers"));
}

#[test]
fn refuses_untracked_file_referencing_attachments() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &empty_state()).unwrap();
    write_vault_file(
        dir.path(),
        "Notes/HasAttachment.md",
        "Look:\n\n![pic](attachments/pic.jpg)\n",
    );
    let entries = plan_entries(dir.path());
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].resolution, PlanResolution::Refused);
    assert!(reason(&entries[0]).contains("attachments"));
}

#[test]
fn ignores_a_file_already_tracked() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), "REC1", "Synced text").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", "Synced text");
    write_clone_state(dir.path(), &state()).unwrap();
    assert!(plan_entries(dir.path()).is_empty());
}

#[test]
fn ignores_md_files_inside_attachments_directories() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), "REC1", "Synced text").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", "Synced text");
    write_vault_file(dir.path(), "Notes/attachments/Nested.md", "Hello");
    write_clone_state(dir.path(), &state()).unwrap();
    assert!(plan_entries(dir.path()).is_empty());
}

#[test]
fn missing_tracked_file_needs_a_live_check() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), "REC1", "Synced text").unwrap();
    write_clone_state(dir.path(), &state()).unwrap();
    assert_unbound(dir.path());
}

#[test]
fn pairs_missing_file_with_identical_untracked_one_as_move() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), "REC1", "Synced text").unwrap();
    write_vault_file(dir.path(), "Recipes/Tracked.md", "Synced text");
    write_clone_state(dir.path(), &state()).unwrap();
    assert_unbound(dir.path());
}

#[test]
fn refuses_local_move_into_sharer_area_as_a_move() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), "REC1", "Synced text").unwrap();
    write_vault_file(dir.path(), "Pat/Tracked.md", "Synced text");
    write_clone_state(dir.path(), &state()).unwrap();
    let entries = plan_entries(dir.path());
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, PlanEntryKind::Move);
    assert_eq!(entries[0].previous_file.as_deref(), Some("Notes/Tracked.md"));
    assert_eq!(entries[0].file, "Pat/Tracked.md");
    assert_eq!(entries[0].resolution, PlanResolution::Refused);
    assert!(reason(&entries[0]).contains("sharer's area"));
}

#[test]
fn pairs_moved_and_edited_note_by_unique_basename() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), "REC1", "Synced text").unwrap();
    write_vault_file(dir.path(), "Pat/Tracked.md", "Edited after moving");
    write_clone_state(dir.path(), &state()).unwrap();
    let entries = plan_entries(dir.path());
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, PlanEntryKind::Move);
    assert_eq!(entries[0].previous_file.as_deref(), Some("Notes/Tracked.md"));
}

fn attachment(file: &str) -> AttachmentEntry {
    AttachmentEntry {
        file: file.into(),
        media_record_name: "MEDIA1".into(),
        media_file_checksum: "abc".into(),
        note_record_name: "REC1".into(),
    }
}

#[test]
fn moving_a_note_with_tracked_attachments_reaches_network() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = state();
    s.attachments = Some(
        [("ATT1".to_owned(), attachment("Notes/attachments/pic.jpg"))]
            .into_iter()
            .collect(),
    );
    write_base_copy(dir.path(), "REC1", "Synced text").unwrap();
    write_vault_file(dir.path(), "Recipes/Tracked.md", "Synced text");
    write_clone_state(dir.path(), &s).unwrap();
    assert_unbound(dir.path());
}

#[test]
fn deleting_a_note_with_a_tracked_attachment_reaches_network() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = state();
    s.attachments = Some(
        [("ATT1".to_owned(), attachment("Notes/attachments/keep.jpg"))]
            .into_iter()
            .collect(),
    );
    write_base_copy(dir.path(), "REC1", "Synced text").unwrap();
    write_clone_state(dir.path(), &s).unwrap();
    assert_unbound(dir.path());
}

#[test]
fn deleting_a_note_with_a_tracked_table_attachment_reaches_network() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = state();
    s.table_attachments = Some(
        [(
            "ATT-TABLE-1".to_owned(),
            TableAttachmentEntry {
                note_record_name: "REC1".into(),
            },
        )]
        .into_iter()
        .collect(),
    );
    write_base_copy(dir.path(), "REC1", "Synced text").unwrap();
    write_clone_state(dir.path(), &s).unwrap();
    assert_unbound(dir.path());
}

// --- remote-change merges ---------------------------------------------------------

#[test]
fn remote_merge_keeps_merged_file_modified() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = state();
    let entry = s.notes["REC1"].clone();
    write_base_copy(dir.path(), "REC1", "line one\n\nline two\n").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", "line one edited locally\n\nline two\n");
    let merged = merge_remote_change(
        dir.path(),
        "REC1",
        "",
        "line one edited locally\n\nline two\n",
        "line one\n\nline two edited remotely\n",
        "2b",
    )
    .unwrap();
    apply_remote_merge(dir.path(), &mut s, "REC1", &entry, &merged).unwrap();
    assert!(!merged.has_conflict);
    assert_eq!(
        read(dir.path(), "Notes/Tracked.md"),
        "line one edited locally\n\nline two edited remotely\n"
    );
    assert_eq!(
        read_base_copy(dir.path(), "REC1").unwrap().as_deref(),
        Some("line one\n\nline two edited remotely\n")
    );
    assert_eq!(
        local_file_state(dir.path(), &s.notes["REC1"], "REC1", TitleMode::InBody).unwrap(),
        LocalFileState::Modified
    );
    assert_eq!(s.notes["REC1"].record_change_tag, "2b");
}

#[test]
fn remote_merge_with_tag_only_bump_leaves_edit_uploadable() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = state();
    let entry = s.notes["REC1"].clone();
    write_base_copy(dir.path(), "REC1", "shared text\n").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", "shared text plus my edit\n");
    let merged = merge_remote_change(
        dir.path(),
        "REC1",
        "",
        "shared text plus my edit\n",
        "shared text\n",
        "2b",
    )
    .unwrap();
    apply_remote_merge(dir.path(), &mut s, "REC1", &entry, &merged).unwrap();
    assert_eq!(read(dir.path(), "Notes/Tracked.md"), "shared text plus my edit\n");
    assert_eq!(
        read_base_copy(dir.path(), "REC1").unwrap().as_deref(),
        Some("shared text\n")
    );
    assert_eq!(
        local_file_state(dir.path(), &s.notes["REC1"], "REC1", TitleMode::InBody).unwrap(),
        LocalFileState::Modified
    );
    assert_eq!(s.notes["REC1"].record_change_tag, "2b");
}

#[test]
fn remote_merge_preserves_frontmatter() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = state();
    let entry = s.notes["REC1"].clone();
    write_base_copy(dir.path(), "REC1", "body\n").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", "---\nkeep: me\n---\n\nbody edited\n");
    let merged = merge_remote_change(
        dir.path(),
        "REC1",
        "---\nkeep: me\n---\n\n",
        "body edited\n",
        "body\n",
        "2b",
    )
    .unwrap();
    apply_remote_merge(dir.path(), &mut s, "REC1", &entry, &merged).unwrap();
    let written = read(dir.path(), "Notes/Tracked.md");
    assert!(written.starts_with("---\nkeep: me\n---\n"));
    assert!(written.ends_with("body edited\n"));
}

#[test]
fn remote_merge_conflict_writes_markers_and_keeps_base() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = state();
    let entry = s.notes["REC1"].clone();
    write_base_copy(dir.path(), "REC1", "shared line\n").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", "shared line edited locally\n");
    let merged = merge_remote_change(
        dir.path(),
        "REC1",
        "",
        "shared line edited locally\n",
        "shared line edited remotely\n",
        "2b",
    )
    .unwrap();
    apply_remote_merge(dir.path(), &mut s, "REC1", &entry, &merged).unwrap();
    assert!(merged.has_conflict);
    let written = read(dir.path(), "Notes/Tracked.md");
    assert!(written.contains("<<<<<<< local"));
    assert!(written.contains(">>>>>>> remote"));
    assert_eq!(
        read_base_copy(dir.path(), "REC1").unwrap().as_deref(),
        Some("shared line\n")
    );
    assert_eq!(s.notes["REC1"].record_change_tag, "2b");
}

#[test]
fn never_re_merges_a_file_that_still_carries_conflict_markers() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), "REC1", "shared line\n").unwrap();
    write_vault_file(
        dir.path(),
        "Notes/Tracked.md",
        "<<<<<<< local\nshared line edited locally\n=======\nshared line edited remotely\n>>>>>>> remote\n",
    );
    write_clone_state(dir.path(), &state()).unwrap();
    let entries = plan(dir.path()).entries;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].entry.resolution, PlanResolution::Conflict);
    assert!(reason(&entries[0].entry).contains("still contains diff3 conflict markers"));
    assert!(entries[0].action.is_none());
}

#[test]
fn run_push_returns_no_entries_and_zero_pushed_when_plan_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), "REC1", "Synced text").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", "Synced text");
    write_clone_state(dir.path(), &state()).unwrap();
    let result = run_push_with(&no_network(), dir.path(), &mut |_| {}, &PushOptions::default()).unwrap();
    assert_eq!(
        serde_json::to_string(&result).unwrap(),
        r#"{"dryRun":false,"entries":[],"unchanged":1,"notices":[],"pushed":0}"#
    );
}

// --- id-in-frontmatter pairing ------------------------------------------------

const NOTE_ID: &str = "089D915D-C76E-4F44-AB80-2190073281A3";
const OTHER_NOTE_ID: &str = "001b9e8a-c474-4311-af32-abe70026b346";

fn id_state() -> CloneState {
    let base = state();
    let rec1 = base.notes["REC1"].clone();
    with_notes(base, vec![(NOTE_ID, rec1)])
}

fn with_id(id: &str, body: &str) -> String {
    format!("---\napple-note-id: {id}\n---\n\n{body}")
}

#[test]
fn id_pairs_a_note_renamed_moved_and_edited_at_once() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), NOTE_ID, "Synced text").unwrap();
    write_vault_file(
        dir.path(),
        "Pat/Totally Different.md",
        &with_id(NOTE_ID, "Edited after renaming"),
    );
    write_clone_state(dir.path(), &id_state()).unwrap();
    let entries = plan_entries(dir.path());
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, PlanEntryKind::Move);
    assert_eq!(entries[0].previous_file.as_deref(), Some("Notes/Tracked.md"));
    assert_eq!(entries[0].file, "Pat/Totally Different.md");
}

#[test]
fn envelope_stripped_falls_back_to_delete_plus_create() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), NOTE_ID, "Synced text").unwrap();
    write_vault_file(dir.path(), "Pat/Totally Different.md", "Edited after renaming");
    write_clone_state(dir.path(), &id_state()).unwrap();
    assert_unbound(dir.path());
}

/// A copy of a tracked note's file is a new note, as a duplicated note is
/// in Notes: the create gives it its own id.
#[test]
fn copy_with_original_in_place_is_a_create() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), NOTE_ID, "Synced text").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", "Synced text");
    write_vault_file(dir.path(), "Recipes/Tracked copy.md", &with_id(NOTE_ID, "Synced text"));
    write_clone_state(dir.path(), &id_state()).unwrap();
    assert_unbound(dir.path());
}

/// A byte-identical twin of the tracked file is a copy like any other.
#[test]
fn byte_identical_twin_is_a_create() {
    let dir = tempfile::tempdir().unwrap();
    let file = with_id(NOTE_ID, "Synced text");
    write_base_copy(dir.path(), NOTE_ID, "Synced text").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", &file);
    write_vault_file(dir.path(), "Notes/Tracked 2.md", &file);
    write_clone_state(dir.path(), &id_state()).unwrap();
    assert_unbound(dir.path());
}

/// Without the id line the same copy is an ordinary new note.
#[test]
fn copy_without_the_id_line_is_still_a_create() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), NOTE_ID, "Synced text").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", &with_id(NOTE_ID, "Synced text"));
    write_vault_file(dir.path(), "Notes/Tracked 2.md", "Synced text");
    write_clone_state(dir.path(), &id_state()).unwrap();
    assert_unbound(dir.path());
}

#[test]
fn duplicate_id_claims_without_original_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), NOTE_ID, "Synced text").unwrap();
    write_vault_file(dir.path(), "Recipes/Pie.md", &with_id(NOTE_ID, "Synced text"));
    write_vault_file(dir.path(), "Recipes/Pie copy.md", &with_id(NOTE_ID, "Synced text"));
    write_clone_state(dir.path(), &id_state()).unwrap();
    let entries = plan_entries(dir.path());
    assert_eq!(entries.len(), 2);
    for entry in &entries {
        assert_eq!(entry.resolution, PlanResolution::Refused);
        assert!(reason(entry).contains("apple-note-id"));
        assert!(reason(entry).contains("line from every copy but one"));
    }
    assert!(!entries.iter().any(|e| e.kind == PlanEntryKind::Move));
    assert!(!entries.iter().any(|e| e.kind == PlanEntryKind::Delete));
}

#[test]
fn id_from_another_vault_plans_as_new_note_with_notice() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), NOTE_ID, "Synced text").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", "Synced text");
    write_vault_file(
        dir.path(),
        "Pat/From Elsewhere.md",
        &with_id(OTHER_NOTE_ID, "Someone else's note"),
    );
    write_clone_state(dir.path(), &id_state()).unwrap();
    let result = plan(dir.path());
    assert_eq!(result.entries.len(), 1);
    assert_eq!(result.entries[0].entry.kind, PlanEntryKind::Create);
    assert_eq!(result.notices.len(), 1);
    assert!(
        result.notices[0]
            .message
            .contains("doesn't track - pushing it as a new note")
    );
}

const CONFLICT_COPY: &str = "Notes/Tracked.sync-conflict-20261114-103000-ABCDEFG.md";

fn conflict_notices(result: &BuildPushPlanResult) -> Vec<&str> {
    result
        .notices
        .iter()
        .map(|n| n.message.as_str())
        .filter(|m| m.contains("Syncthing conflict copy"))
        .collect()
}

#[test]
fn a_syncthing_conflict_copy_is_reported_and_not_created_as_a_note() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &id_state()).unwrap();
    write_base_copy(dir.path(), NOTE_ID, "Synced text").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", &with_id(NOTE_ID, "Synced text"));
    write_vault_file(dir.path(), CONFLICT_COPY, &with_id(NOTE_ID, "The phone's version"));
    // Not Syncthing's shape: an ordinary new note (refused here only for
    // where it is, so the plan needs no network).
    write_vault_file(dir.path(), "Pat/About.sync-conflict-files.md", "A note of its own");
    let result = plan(dir.path());
    let files: Vec<&str> = result.entries.iter().map(|e| e.entry.file.as_str()).collect();
    assert_eq!(files, ["Pat/About.sync-conflict-files.md"]);
    assert_eq!(result.entries[0].entry.kind, PlanEntryKind::Create);
    assert_eq!(
        conflict_notices(&result),
        [format!(
            "{CONFLICT_COPY} is a Syncthing conflict copy, so it is not synced - merge what you want from it into \
             the note and delete it"
        )]
    );
}

#[test]
fn a_syncthing_conflict_copy_is_not_taken_for_the_note_whose_file_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    // A shared note, so that its missing file is a refused delete and the
    // plan needs no network.
    let state = with_notes(state(), vec![(NOTE_ID, shared_note("Pat/Tracked.md", None))]);
    write_clone_state(dir.path(), &state).unwrap();
    write_base_copy(dir.path(), NOTE_ID, "Synced text").unwrap();
    // Same id, same text and (but for the infix) same name: every pairing
    // rule would otherwise take it for the note, moved.
    let copy = "Pat/Tracked.sync-conflict-20261114-103000-ABCDEFG.md";
    write_vault_file(dir.path(), copy, &with_id(NOTE_ID, "Synced text"));
    let result = plan(dir.path());
    let entries: Vec<(PlanEntryKind, &str)> = result
        .entries
        .iter()
        .map(|e| (e.entry.kind, e.entry.file.as_str()))
        .collect();
    assert_eq!(entries, [(PlanEntryKind::Delete, "Pat/Tracked.md")]);
    assert_eq!(result.entries[0].entry.resolution, PlanResolution::Refused);
    assert_eq!(conflict_notices(&result).len(), 1);
}

#[test]
fn tracked_file_with_stripped_frontmatter_is_still_that_note() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), NOTE_ID, "Synced text").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", "Edited, and the id is gone");
    write_clone_state(dir.path(), &id_state()).unwrap();
    assert_unbound(dir.path());
}

#[test]
fn malformed_id_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), NOTE_ID, "Synced text").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", "Synced text");
    write_vault_file(
        dir.path(),
        "Pat/Broken.md",
        "---\napple-note-id: not-a-uuid\n---\n\nA new note",
    );
    write_clone_state(dir.path(), &id_state()).unwrap();
    let result = plan(dir.path());
    assert_eq!(result.entries.len(), 1);
    assert_eq!(result.entries[0].entry.kind, PlanEntryKind::Create);
    assert!(result.notices.is_empty());
}

// --- filename-as-title vaults -------------------------------------------------

fn title_mode_state() -> CloneState {
    CloneState {
        title_mode: Some(TitleMode::Filename),
        ..state()
    }
}

#[test]
fn empty_file_is_a_title_only_note_in_filename_vault() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &with_notes(title_mode_state(), vec![])).unwrap();
    write_vault_file(dir.path(), "Recipes/Sourdough.md", "");
    assert_unbound(dir.path());
}

#[test]
fn empty_file_in_in_body_vault_is_nothing_to_create() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &empty_state()).unwrap();
    write_vault_file(dir.path(), "Recipes/Sourdough.md", "");
    let entries = plan_entries(dir.path());
    assert_eq!(entries[0].resolution, PlanResolution::Refused);
    assert!(reason(&entries[0]).contains("the file is empty"));
}

#[test]
fn emptying_body_in_filename_vault_is_an_ordinary_edit() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), "REC1", "Synced text").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", "");
    write_clone_state(dir.path(), &title_mode_state()).unwrap();
    assert_unbound(dir.path());
}

#[test]
fn renaming_a_note_with_attachments_in_place_is_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = title_mode_state();
    s.attachments = Some(
        [("ATT1".to_owned(), attachment("Notes/attachments/pic.jpg"))]
            .into_iter()
            .collect(),
    );
    write_base_copy(dir.path(), "REC1", "Synced text").unwrap();
    write_vault_file(dir.path(), "Notes/Renamed.md", "Synced text");
    write_clone_state(dir.path(), &s).unwrap();
    assert_unbound(dir.path());
}

// --- apple-note-title as a retitle request ----------------------------------------

#[test]
fn clean_files_apple_note_title_goes_to_the_network() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), "REC1", "Synced text").unwrap();
    write_vault_file(
        dir.path(),
        "Notes/Tracked.md",
        "---\napple-note-title: \"A new title\"\n---\nSynced text",
    );
    write_clone_state(dir.path(), &title_mode_state()).unwrap();
    assert_unbound(dir.path());
}

#[test]
fn in_body_vault_ignores_apple_note_title() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), "REC1", "Synced text").unwrap();
    write_vault_file(
        dir.path(),
        "Notes/Tracked.md",
        "---\napple-note-title: \"A new title\"\n---\nSynced text",
    );
    write_clone_state(dir.path(), &state()).unwrap();
    assert!(plan_entries(dir.path()).is_empty());
}

#[test]
fn still_ignores_ordinary_frontmatter_on_a_clean_file() {
    let dir = tempfile::tempdir().unwrap();
    write_base_copy(dir.path(), "REC1", "Synced text").unwrap();
    write_vault_file(
        dir.path(),
        "Notes/Tracked.md",
        "---\ntags: [personal]\n---\nSynced text",
    );
    write_clone_state(dir.path(), &title_mode_state()).unwrap();
    assert!(plan_entries(dir.path()).is_empty());
}

// --- folder directories renamed, deleted or made here --------------------------

fn folder_index(dirs: &[(&str, &str)]) -> IndexMap<String, icloud_notes_sync::vault::layout::StateDirInfo> {
    dirs.iter()
        .map(|(dir, rn)| {
            (
                dir.to_string(),
                icloud_notes_sync::vault::layout::StateDirInfo::Folder {
                    folder_record_name: rn.to_string(),
                    shared_zone_owner: None,
                    permission: None,
                },
            )
        })
        .collect()
}

fn on_disk(dirs: &[&str]) -> std::collections::HashSet<String> {
    dirs.iter().map(|d| d.to_string()).collect()
}

fn tracked(file: &str) -> NoteEntry {
    NoteEntry {
        file: file.into(),
        ..Default::default()
    }
}

/// The default folder is the vault's top directory: never renamed or
/// deleted, whatever its notes do, and never planned as a folder to make.
#[test]
fn the_vault_top_is_never_a_folder_rename_delete_or_create() {
    let index = folder_index(&[("", "DefaultFolder-CloudKit"), ("Travel", "F1")]);
    let notes = IndexMap::from([("N1".to_string(), tracked("Iran.md"))]);
    let moves = vec![("N1".to_string(), notes["N1"].clone(), "Trips/Iran.md".to_string())];
    let (renames, deletes) = plan_folder_dir_changes(
        &index,
        &on_disk(&["Travel", "Trips"]),
        &notes,
        &moves,
        &Default::default(),
    );
    assert!(renames.is_empty(), "{renames:?}");
    assert!(deletes.is_empty(), "{deletes:?}");
    let plan = icloud_notes_sync::vault::folders::plan_folder_creates(["", "Trips"], &index, &mut || "NEW".into());
    assert_eq!(plan.folders.len(), 1);
    assert_eq!(plan.folders[0].dir_path, "Trips");
    assert_eq!(plan.folders[0].parent_record_name, None);
}

#[test]
fn a_folder_directory_whose_notes_all_moved_beside_it_is_a_rename() {
    let index = folder_index(&[
        ("Notes", "DefaultFolder-CloudKit"),
        ("Travel", "F1"),
        ("Travel/Old", "F2"),
    ]);
    let notes = IndexMap::from([
        ("N1".to_string(), tracked("Travel/Iran.md")),
        ("N2".to_string(), tracked("Travel/Oman.md")),
    ]);
    let moves = vec![
        ("N1".to_string(), notes["N1"].clone(), "Trips/Iran.md".to_string()),
        ("N2".to_string(), notes["N2"].clone(), "Trips/Oman.md".to_string()),
    ];
    let (renames, deletes) = plan_folder_dir_changes(
        &index,
        &on_disk(&["Notes", "Trips", "Trips/Old"]),
        &notes,
        &moves,
        &Default::default(),
    );
    assert_eq!(
        renames,
        vec![FolderRename {
            record_name: "F1".into(),
            from: "Travel".into(),
            to: "Trips".into()
        }]
    );
    assert!(deletes.is_empty(), "the subfolder went along: {deletes:?}");
}

#[test]
fn an_empty_folder_directory_renamed_is_a_rename() {
    let index = folder_index(&[("Notes", "DefaultFolder-CloudKit"), ("Empty", "F1")]);
    let (renames, deletes) = plan_folder_dir_changes(
        &index,
        &on_disk(&["Notes", "Renamed"]),
        &IndexMap::new(),
        &[],
        &Default::default(),
    );
    assert_eq!(renames.len(), 1);
    assert_eq!(renames[0].to, "Renamed");
    assert!(deletes.is_empty());
}

#[test]
fn a_folder_directory_gone_with_its_notes_is_a_delete_deepest_first() {
    let index = folder_index(&[("Notes", "DefaultFolder-CloudKit"), ("Old", "F1"), ("Old/Inner", "F2")]);
    let notes = IndexMap::from([("N1".to_string(), tracked("Old/a.md"))]);
    let (renames, deletes) = plan_folder_dir_changes(&index, &on_disk(&["Notes"]), &notes, &[], &Default::default());
    assert!(renames.is_empty());
    assert_eq!(
        deletes,
        vec![
            ("Old/Inner".to_string(), "F2".to_string()),
            ("Old".to_string(), "F1".to_string())
        ]
    );
}

#[test]
fn the_default_folder_is_never_deleted() {
    let index = folder_index(&[("Notes", "DefaultFolder-CloudKit")]);
    let (renames, deletes) = plan_folder_dir_changes(&index, &on_disk(&[]), &IndexMap::new(), &[], &Default::default());
    assert!(renames.is_empty() && deletes.is_empty());
}

/// Removing the `apple-note-title` line asks for the title the file name
/// spells: a retitle, which needs the live record.
#[test]
fn removing_the_title_key_retitles_to_the_file_name() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = state();
    s.title_mode = Some(TitleMode::Filename);
    s.notes.get_mut("REC1").unwrap().frontmatter_title = Some("Restaurants ".into());
    write_clone_state(dir.path(), &s).unwrap();
    write_base_copy(dir.path(), "REC1", "Synced text").unwrap();
    write_vault_file(
        dir.path(),
        "Notes/Tracked.md",
        "---\napple-note-id: REC1\n---\n\nSynced text",
    );
    assert_unbound(dir.path());
}

/// A title no file name can hold lives only in the key; YAML broken around
/// it doesn't read as the key removed, so nothing retitles to "Untitled".
#[test]
fn unreadable_frontmatter_is_not_a_request_for_the_file_name_title() {
    let dir = tempfile::tempdir().unwrap();
    let long = "A title far too long for any file name to hold, ".repeat(3);
    let mut s = state();
    s.title_mode = Some(TitleMode::Filename);
    let entry = s.notes.get_mut("REC1").unwrap();
    entry.file = "Notes/Untitled.md".into();
    entry.frontmatter_title = Some(long.clone());
    write_clone_state(dir.path(), &s).unwrap();
    write_base_copy(dir.path(), "REC1", "Synced text").unwrap();
    write_vault_file(
        dir.path(),
        "Notes/Untitled.md",
        &format!("---\napple-note-id: REC1\napple-note-title: {long:?}\ntags: [reading\n---\n\nSynced text"),
    );
    let result = plan(dir.path());
    assert!(result.entries.is_empty());
    assert!(
        result.notices.iter().any(|n| n
            .message
            .starts_with("Notes/Untitled.md: the frontmatter isn't valid YAML")),
        "{:?}",
        result.notices
    );
}

#[test]
fn notes_put_in_an_attachments_directory_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &state()).unwrap();
    write_base_copy(dir.path(), "REC1", "Synced text").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", "Synced text");
    write_vault_file(dir.path(), "Notes/Attachments/Idea.md", "An idea");
    let result = plan(dir.path());
    assert!(result.entries.is_empty());
    assert!(
        result
            .notices
            .iter()
            .any(|n| n.message.starts_with("Notes/Attachments/ holds note files")),
        "{:?}",
        result.notices
    );
}

// --- local_changes: what the Notes app's background timer asks every minute

/// Every path under the vault with its contents, to show a check wrote nothing.
fn snapshot(dir: &Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                out.push((p.clone(), Vec::new()));
                stack.push(p);
            } else {
                out.push((p.clone(), std::fs::read(&p).unwrap()));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn local_changes_nothing_to_push_in_a_clean_vault() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &state()).unwrap();
    write_base_copy(dir.path(), "REC1", "Hello").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", "Hello");
    let r = local_changes(dir.path()).unwrap();
    assert!(
        !r.pending && r.files.is_empty() && r.newest_change_ms.is_none(),
        "{r:?}"
    );
}

/// What push --dry-run would connect for (here: an unbound account) is
/// pending, found with no connector at all, and without writing a byte.
#[test]
fn local_changes_an_edit_is_pending_with_its_file_and_time() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &state()).unwrap();
    write_base_copy(dir.path(), "REC1", "Hello").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", "Hello edited");
    let before = snapshot(dir.path());
    let r = local_changes(dir.path()).unwrap();
    assert_eq!(snapshot(dir.path()), before, "local_changes wrote to the vault");
    assert!(r.pending, "{r:?}");
    assert_eq!(r.files, vec!["Notes/Tracked.md".to_owned()]);
    let mtime = std::fs::metadata(dir.path().join("Notes/Tracked.md"))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    assert_eq!(r.newest_change_ms, Some(mtime));
    assert_unbound(dir.path());
}

#[test]
fn local_changes_new_and_deleted_files_and_folders_are_pending() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &state()).unwrap();
    write_base_copy(dir.path(), "REC1", "Hello").unwrap();
    // The tracked note's file is gone: a delete, timed by its directory.
    let r = local_changes(dir.path()).unwrap();
    assert!(r.pending && r.files == vec!["Notes/Tracked.md".to_owned()], "{r:?}");
    assert!(r.newest_change_ms.is_some());
    write_vault_file(dir.path(), "Notes/Tracked.md", "Hello");
    write_vault_file(dir.path(), "Brand New/Note.md", "Hi");
    let r = local_changes(dir.path()).unwrap();
    assert!(r.pending, "{r:?}");
    assert_eq!(r.files, vec!["Brand New".to_owned(), "Brand New/Note.md".to_owned()]);
}

/// A change the plan refuses by itself is sent by no push: not pending, so
/// the timer does not sync for it every minute.
#[test]
fn local_changes_a_refused_change_is_not_pending() {
    let dir = tempfile::tempdir().unwrap();
    write_clone_state(dir.path(), &state()).unwrap();
    write_base_copy(dir.path(), "REC1", "Hello").unwrap();
    write_vault_file(
        dir.path(),
        "Notes/Tracked.md",
        "a\n<<<<<<< local\nb\n=======\nc\n>>>>>>> remote\n",
    );
    write_vault_file(dir.path(), "Notes/Empty.md", "");
    let r = local_changes(dir.path()).unwrap();
    assert!(!r.pending && r.files.is_empty(), "{r:?}");
}

/// A push cut off after it created notes leaves them to settle with
/// iCloud, which the next push does: pending.
#[test]
fn local_changes_a_cut_off_push_is_pending() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = state();
    s.extra.insert("pendingCreates".into(), serde_json::json!({}));
    write_clone_state(dir.path(), &s).unwrap();
    write_base_copy(dir.path(), "REC1", "Hello").unwrap();
    write_vault_file(dir.path(), "Notes/Tracked.md", "Hello");
    assert!(local_changes(dir.path()).unwrap().pending);
}

#[test]
fn local_changes_refuses_a_vault_not_cloned() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        local_changes(dir.path()),
        Err(Error::NotClonedDirectory { .. })
    ));
}
