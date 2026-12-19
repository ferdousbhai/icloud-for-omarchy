//! Folder directories: reconciling them with the account's folders, and
//! planning new folders. Originally derived from icloud-md's tests.

use crate::common;

use common::{read, write_vault_file};

use std::collections::HashSet;

use icloud_notes_sync::cloudkit::{CloudKitRecord, FieldValue};
use icloud_notes_sync::vault::base::{read_base_copy, write_base_copy};
use icloud_notes_sync::vault::folders::{
    FolderCreatePlan, PlannedFolder, Relocation, plan_folder_creates, reconcile_note_placements,
    relocate_note_attachments, remove_stale_dirs,
};
use icloud_notes_sync::vault::layout::{PreviousLayout, StateDirInfo, build_vault_layout};
use icloud_notes_sync::vault::state::{AttachmentEntry, FolderEntry, NoteEntry, SharerHomeEntry};
use indexmap::IndexMap;
use serde_json::json;

// --- folderReconcile -------------------------------------------------------------

fn folder_record(record_name: &str, title: &str) -> CloudKitRecord {
    let mut fields = IndexMap::new();
    fields.insert(
        "TitleEncrypted".to_owned(),
        FieldValue {
            value: json!(icloud_notes_sync::js::base64_encode(title.as_ref())),
            type_: "ENCRYPTED_BYTES".into(),
        },
    );
    CloudKitRecord {
        record_name: record_name.into(),
        record_type: "Folder".into(),
        fields,
        ..Default::default()
    }
}

fn note(file: &str, tag: &str, date: i64, folder: &str) -> NoteEntry {
    let mut e = NoteEntry::new(file, tag, date);
    e.folder_record_name = Some(folder.into());
    e
}

fn attachment(file: &str, media: &str, checksum: &str, note: &str) -> AttachmentEntry {
    AttachmentEntry {
        file: file.into(),
        media_record_name: media.into(),
        media_file_checksum: checksum.into(),
        note_record_name: note.into(),
    }
}

fn alpha_beta_layout() -> icloud_notes_sync::vault::layout::VaultLayout {
    build_vault_layout(
        &[
            folder_record("DefaultFolder-CloudKit", "Notes"),
            folder_record("A", "Alpha"),
            folder_record("B", "Beta"),
        ],
        &[],
        PreviousLayout::default(),
    )
}

#[test]
fn remote_folder_rename_moves_note_and_empties_old_dir() {
    let root = icloud_session::temp::tempdir().unwrap();
    let root = root.path();
    let folders: IndexMap<String, FolderEntry> = [
        ("DefaultFolder-CloudKit".to_owned(), FolderEntry::new("Notes", "Notes")),
        ("F".to_owned(), FolderEntry::new("Recipes", "Recipes")),
    ]
    .into_iter()
    .collect();
    let homes: IndexMap<String, SharerHomeEntry> = IndexMap::new();
    let layout = build_vault_layout(
        &[
            folder_record("DefaultFolder-CloudKit", "Notes"),
            folder_record("F", "Cooking"),
        ],
        &[],
        PreviousLayout {
            folders: Some(&folders),
            sharer_homes: Some(&homes),
            ..Default::default()
        },
    );
    assert_eq!(layout.folder_dirs["F"], "Cooking");

    let mut notes: IndexMap<String, NoteEntry> = IndexMap::new();
    notes.insert("REC".into(), note("Recipes/Pie.md", "a", 1, "F"));
    write_vault_file(root, "Recipes/Pie.md", "pie");
    std::fs::create_dir_all(root.join("Cooking")).unwrap();

    let relocations = reconcile_note_placements(root, &layout, &mut notes, &mut IndexMap::new()).unwrap();
    assert_eq!(
        relocations,
        vec![Relocation {
            from: "Recipes/Pie.md".into(),
            to: "Cooking/Pie.md".into(),
        }]
    );
    assert_eq!(notes["REC"].file, "Cooking/Pie.md");
    assert_eq!(read(root, "Cooking/Pie.md"), "pie");

    let current: HashSet<String> = layout.all_dirs.iter().cloned().collect();
    remove_stale_dirs(root, &["Notes".to_owned(), "Recipes".to_owned()], &current);
    assert!(!root.join("Recipes").exists());
}

#[test]
fn remote_note_move_relocates_file_and_attachment() {
    let root = icloud_session::temp::tempdir().unwrap();
    let root = root.path();
    let layout = alpha_beta_layout();
    let mut notes: IndexMap<String, NoteEntry> = IndexMap::new();
    notes.insert("REC".into(), note("Alpha/Photo note.md", "a", 1, "B"));
    let mut attachments: IndexMap<String, AttachmentEntry> = IndexMap::new();
    attachments.insert(
        "ATT".into(),
        attachment("Alpha/attachments/photo.jpeg", "M", "c", "REC"),
    );
    write_vault_file(root, "Alpha/Photo note.md", "![photo.jpeg](attachments/photo.jpeg)");
    write_vault_file(root, "Alpha/attachments/photo.jpeg", "bytes");

    let relocations = reconcile_note_placements(root, &layout, &mut notes, &mut attachments).unwrap();
    assert_eq!(relocations.len(), 1);
    assert_eq!(notes["REC"].file, "Beta/Photo note.md");
    assert_eq!(attachments["ATT"].file, "Beta/attachments/photo.jpeg");
    assert_eq!(read(root, "Beta/attachments/photo.jpeg"), "bytes");
    assert_eq!(
        read(root, "Beta/Photo note.md"),
        "![photo.jpeg](attachments/photo.jpeg)"
    );
}

#[test]
fn basename_collision_in_target_uniquifies() {
    let root = icloud_session::temp::tempdir().unwrap();
    let root = root.path();
    let layout = alpha_beta_layout();
    let mut notes: IndexMap<String, NoteEntry> = IndexMap::new();
    notes.insert("REC-STAY".into(), note("Beta/Pie.md", "a", 1, "B"));
    notes.insert("REC-MOVE".into(), note("Alpha/Pie.md", "b", 2, "B"));
    write_vault_file(root, "Beta/Pie.md", "staying");
    write_vault_file(root, "Alpha/Pie.md", "moving");

    reconcile_note_placements(root, &layout, &mut notes, &mut IndexMap::new()).unwrap();
    assert_eq!(notes["REC-STAY"].file, "Beta/Pie.md");
    assert_eq!(notes["REC-MOVE"].file, "Beta/Pie 2.md");
    assert_eq!(read(root, "Beta/Pie 2.md"), "moving");
}

#[test]
fn attachment_collision_rewrites_body_and_base_copy_identically() {
    let root = icloud_session::temp::tempdir().unwrap();
    let root = root.path();
    let layout = alpha_beta_layout();
    let body = "![photo.jpeg](attachments/photo.jpeg)";
    let mut notes: IndexMap<String, NoteEntry> = IndexMap::new();
    notes.insert("REC-STAY".into(), note("Beta/Staying.md", "a", 1, "B"));
    notes.insert("REC-MOVE".into(), note("Alpha/Moving.md", "b", 2, "B"));
    let mut attachments: IndexMap<String, AttachmentEntry> = IndexMap::new();
    attachments.insert(
        "ATT-STAY".into(),
        attachment("Beta/attachments/photo.jpeg", "M1", "c1", "REC-STAY"),
    );
    attachments.insert(
        "ATT-MOVE".into(),
        attachment("Alpha/attachments/photo.jpeg", "M2", "c2", "REC-MOVE"),
    );
    write_vault_file(root, "Beta/Staying.md", body);
    write_vault_file(root, "Beta/attachments/photo.jpeg", "staying-bytes");
    write_vault_file(root, "Alpha/Moving.md", body);
    write_vault_file(root, "Alpha/attachments/photo.jpeg", "moving-bytes");
    write_base_copy(root, "REC-MOVE", body).unwrap();

    reconcile_note_placements(root, &layout, &mut notes, &mut attachments).unwrap();

    assert_eq!(attachments["ATT-MOVE"].file, "Beta/attachments/photo 2.jpeg");
    let moved = read(root, "Beta/Moving.md");
    // The link pull would write for the new name: the one push takes for it.
    assert_eq!(moved, "![photo 2.jpeg](attachments/photo%202.jpeg)");
    assert_eq!(
        read_base_copy(root, "REC-MOVE").unwrap().as_deref(),
        Some(moved.as_str())
    );
    assert_eq!(read(root, "Beta/attachments/photo.jpeg"), "staying-bytes");
}

#[test]
fn a_moved_attachment_never_replaces_a_file_already_in_the_target() {
    let root = icloud_session::temp::tempdir().unwrap();
    let root = root.path();
    let layout = alpha_beta_layout();
    let body = "![photo.jpeg](attachments/photo.jpeg)";
    let mut notes: IndexMap<String, NoteEntry> = IndexMap::new();
    notes.insert("REC".into(), note("Alpha/Moving.md", "a", 1, "B"));
    let mut attachments: IndexMap<String, AttachmentEntry> = IndexMap::new();
    attachments.insert(
        "ATT".into(),
        attachment("Alpha/attachments/photo.jpeg", "M", "c", "REC"),
    );
    write_vault_file(root, "Alpha/Moving.md", body);
    write_vault_file(root, "Alpha/attachments/photo.jpeg", "moving-bytes");
    // Put there to be attached to a note made here and not pushed yet.
    write_vault_file(root, "Beta/attachments/photo.jpeg", "untracked-bytes");

    reconcile_note_placements(root, &layout, &mut notes, &mut attachments).unwrap();

    assert_eq!(read(root, "Beta/attachments/photo.jpeg"), "untracked-bytes");
    assert_eq!(attachments["ATT"].file, "Beta/attachments/photo 2.jpeg");
    assert_eq!(read(root, "Beta/attachments/photo 2.jpeg"), "moving-bytes");
    assert_eq!(
        read(root, "Beta/Moving.md"),
        "![photo 2.jpeg](attachments/photo%202.jpeg)"
    );
}

#[test]
fn notes_swapping_folders_keep_their_own_attachments() {
    let root = icloud_session::temp::tempdir().unwrap();
    let root = root.path();
    let layout = alpha_beta_layout();
    let body = "![photo.jpeg](attachments/photo.jpeg)";
    let mut notes: IndexMap<String, NoteEntry> = IndexMap::new();
    notes.insert("REC-1".into(), note("Alpha/One.md", "a", 1, "B"));
    notes.insert("REC-2".into(), note("Beta/Two.md", "b", 2, "A"));
    let mut attachments: IndexMap<String, AttachmentEntry> = IndexMap::new();
    attachments.insert(
        "ATT-1".into(),
        attachment("Alpha/attachments/photo.jpeg", "M1", "c1", "REC-1"),
    );
    attachments.insert(
        "ATT-2".into(),
        attachment("Beta/attachments/photo.jpeg", "M2", "c2", "REC-2"),
    );
    write_vault_file(root, "Alpha/One.md", body);
    write_vault_file(root, "Alpha/attachments/photo.jpeg", "one-bytes");
    write_vault_file(root, "Beta/Two.md", body);
    write_vault_file(root, "Beta/attachments/photo.jpeg", "two-bytes");

    reconcile_note_placements(root, &layout, &mut notes, &mut attachments).unwrap();

    assert_eq!(notes["REC-1"].file, "Beta/One.md");
    assert_eq!(notes["REC-2"].file, "Alpha/Two.md");
    assert_eq!(read(root, &attachments["ATT-1"].file), "one-bytes");
    assert_eq!(read(root, &attachments["ATT-2"].file), "two-bytes");
}

#[test]
fn locally_missing_file_left_tracked_at_old_path() {
    let root = icloud_session::temp::tempdir().unwrap();
    let root = root.path();
    let layout = alpha_beta_layout();
    let mut notes: IndexMap<String, NoteEntry> = IndexMap::new();
    notes.insert("REC".into(), note("Alpha/Gone.md", "a", 1, "B"));
    std::fs::create_dir_all(root.join("Alpha")).unwrap();

    let relocations = reconcile_note_placements(root, &layout, &mut notes, &mut IndexMap::new()).unwrap();
    assert!(relocations.is_empty());
    assert_eq!(notes["REC"].file, "Alpha/Gone.md");
}

#[test]
fn remove_stale_dirs_leaves_dir_with_untracked_files() {
    let root = icloud_session::temp::tempdir().unwrap();
    let root = root.path();
    write_vault_file(root, "Old/Keep me.md", "untracked");
    let current: HashSet<String> = ["New".to_owned()].into_iter().collect();
    remove_stale_dirs(root, &["Old".to_owned()], &current);
    assert_eq!(read(root, "Old/Keep me.md"), "untracked");
}

/// A temporary file of a run that was killed (its process is gone) doesn't
/// keep a stale directory: left, push would make it a folder again. One of
/// a process still running, and any other file, does.
#[test]
fn remove_stale_dirs_takes_a_dead_runs_temporaries_along() {
    let root = icloud_session::temp::tempdir().unwrap();
    let root = root.path();
    // No process has this id: one past the largest pid Linux hands out.
    let dead = 4_194_304u32;
    write_vault_file(root, &format!("Old/.{dead}.0.tmp"), "half a note");
    write_vault_file(
        root,
        &format!("Old/attachments/.photo.jpeg.{dead}.3.tmp"),
        "half a download",
    );
    write_vault_file(root, &format!("Busy/.{}.0.tmp", std::process::id()), "being written");
    write_vault_file(
        root,
        &format!("Synced/.syncthing.Pie.md.{dead}.3.tmp"),
        "another tool's",
    );
    write_vault_file(root, &format!("Named/.photo.jpeg.{dead}.3.tmp"), "not in attachments/");
    let stale: Vec<String> = ["Old", "Busy", "Synced", "Named"].map(str::to_owned).to_vec();
    remove_stale_dirs(root, &stale, &HashSet::new());
    assert!(!root.join("Old").exists());
    for kept in ["Busy", "Synced", "Named"] {
        assert_eq!(std::fs::read_dir(root.join(kept)).unwrap().count(), 1, "{kept}");
    }
}

// --- folderCreate ----------------------------------------------------------------

fn index(entries: &[(&str, StateDirInfo)]) -> IndexMap<String, StateDirInfo> {
    entries.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

fn notes_folder() -> StateDirInfo {
    StateDirInfo::Folder {
        folder_record_name: "DefaultFolder-CloudKit".into(),
        shared_zone_owner: None,
        permission: None,
    }
}

fn plan(wanted: &[&str], dir_index: &IndexMap<String, StateDirInfo>) -> FolderCreatePlan {
    let mut n = 0;
    let mut next = move || {
        n += 1;
        format!("new-{n}")
    };
    plan_folder_creates(wanted.iter().copied(), dir_index, &mut next)
}

fn planned(record_name: &str, title: &str, dir_path: &str, parent: Option<&str>) -> PlannedFolder {
    PlannedFolder {
        record_name: record_name.into(),
        title: title.into(),
        dir_path: dir_path.into(),
        parent_record_name: parent.map(str::to_owned),
    }
}

fn dir_paths(plan: &FolderCreatePlan) -> Vec<&str> {
    plan.folders.iter().map(|f| f.dir_path.as_str()).collect()
}

#[test]
fn plans_nothing_when_every_dir_exists() {
    let p = plan(&["Notes"], &index(&[("Notes", notes_folder())]));
    assert!(p.folders.is_empty());
    assert!(p.refusals.is_empty());
    assert_eq!(p.dir_to_record_name["Notes"], "DefaultFolder-CloudKit");
}

#[test]
fn plans_one_top_level_folder() {
    let p = plan(&["Recipes"], &index(&[("Notes", notes_folder())]));
    assert_eq!(p.folders, vec![planned("new-1", "Recipes", "Recipes", None)]);
    assert_eq!(p.dir_to_record_name["Recipes"], "new-1");
}

#[test]
fn plans_nested_folder_parent_first() {
    let p = plan(&["Recipes/Desserts/Cakes"], &index(&[]));
    assert_eq!(
        p.folders,
        vec![
            planned("new-1", "Recipes", "Recipes", None),
            planned("new-2", "Desserts", "Recipes/Desserts", Some("new-1")),
            planned("new-3", "Cakes", "Recipes/Desserts/Cakes", Some("new-2")),
        ]
    );
}

#[test]
fn nests_new_folder_under_existing() {
    let p = plan(&["Notes/Archive"], &index(&[("Notes", notes_folder())]));
    assert_eq!(
        p.folders,
        vec![planned(
            "new-1",
            "Archive",
            "Notes/Archive",
            Some("DefaultFolder-CloudKit")
        )]
    );
}

#[test]
fn plans_shared_parent_once() {
    let p = plan(&["Recipes/Desserts", "Recipes/Mains"], &index(&[]));
    assert_eq!(dir_paths(&p), vec!["Recipes", "Recipes/Desserts", "Recipes/Mains"]);
    let parent = p.folders[0].record_name.clone();
    assert_eq!(p.folders[1].parent_record_name.as_deref(), Some(parent.as_str()));
    assert_eq!(p.folders[2].parent_record_name.as_deref(), Some(parent.as_str()));
}

#[test]
fn orders_parents_before_children() {
    let p = plan(&["A/B/C", "A", "A/B"], &index(&[]));
    assert_eq!(dir_paths(&p), vec!["A", "A/B", "A/B/C"]);
}

#[test]
fn refuses_hidden_directory() {
    let p = plan(&[".obsidian/plugins"], &index(&[]));
    assert!(p.folders.is_empty());
    assert_eq!(p.refusals.len(), 1);
    assert!(p.refusals[0].reason.message().contains("hidden directory"));
}

#[test]
fn refuses_reserved_attachments_at_any_depth() {
    let p = plan(&["Notes/attachments"], &index(&[("Notes", notes_folder())]));
    assert!(p.folders.is_empty());
    assert!(p.refusals[0].reason.message().contains("downloaded attachments"));
}

#[test]
fn refuses_folder_inside_sharer_area() {
    let p = plan(
        &["Someone Else/New Folder"],
        &index(&[(
            "Someone Else",
            StateDirInfo::SharerHome {
                shared_zone_owner: "_owner".into(),
            },
        )]),
    );
    assert!(p.folders.is_empty());
    assert!(p.refusals[0].reason.message().contains("another user's shared area"));
}

#[test]
fn refuses_folder_inside_shared_folder() {
    let p = plan(
        &["Someone Else/Shared Recipes/Sub"],
        &index(&[
            (
                "Someone Else",
                StateDirInfo::SharerHome {
                    shared_zone_owner: "_owner".into(),
                },
            ),
            (
                "Someone Else/Shared Recipes",
                StateDirInfo::Folder {
                    folder_record_name: "shared-1".into(),
                    shared_zone_owner: Some("_owner".into()),
                    permission: None,
                },
            ),
        ]),
    );
    assert!(p.folders.is_empty());
    assert!(p.refusals[0].reason.message().contains("shared folder"));
}

#[test]
fn deep_refusal_leaves_no_half_planned_ancestors() {
    let p = plan(&["Recipes/attachments"], &index(&[]));
    assert!(p.folders.is_empty());
    assert!(!p.dir_to_record_name.contains_key("Recipes"));
    assert_eq!(p.refusals.len(), 1);
}

#[test]
fn ancestor_wanted_by_sibling_survives_refused_branch() {
    let p = plan(&["Recipes/attachments", "Recipes/Mains"], &index(&[]));
    assert_eq!(dir_paths(&p), vec!["Recipes", "Recipes/Mains"]);
    assert_eq!(p.refusals.len(), 1);
    assert_eq!(p.refusals[0].dir_path, "Recipes/attachments");
}

#[test]
fn ignores_vault_root() {
    let p = plan(&["", ""], &index(&[]));
    assert!(p.folders.is_empty());
    assert!(p.refusals.is_empty());
}

/// A note moved here takes its attachment files along; a name already taken
/// in the new folder's `attachments/` gets a " 2" name and the links follow.
#[test]
fn relocating_a_moved_notes_attachments() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let dir = tmp.path();
    write_vault_file(dir, "Notes/attachments/pic.jpg", "mine");
    write_vault_file(dir, "Recipes/attachments/pic.jpg", "someone else's");
    write_vault_file(dir, "Recipes/Tracked.md", "Text ![](attachments/pic.jpg)");
    write_base_copy(dir, "REC1", "Text ![](attachments/pic.jpg)").unwrap();
    let mut attachments = IndexMap::from([(
        "ATT1".to_owned(),
        AttachmentEntry {
            file: "Notes/attachments/pic.jpg".into(),
            media_record_name: "MEDIA1".into(),
            media_file_checksum: "abc".into(),
            note_record_name: "REC1".into(),
        },
    )]);
    relocate_note_attachments(dir, "REC1", "Recipes/Tracked.md", &mut attachments).unwrap();
    assert_eq!(attachments["ATT1"].file, "Recipes/attachments/pic 2.jpg");
    assert_eq!(read(dir, "Recipes/attachments/pic 2.jpg"), "mine");
    assert_eq!(read(dir, "Recipes/attachments/pic.jpg"), "someone else's");
    assert!(!dir.join("Notes/attachments/pic.jpg").exists());
    assert_eq!(read(dir, "Recipes/Tracked.md"), "Text ![](attachments/pic%202.jpg)");
    assert_eq!(
        read_base_copy(dir, "REC1").unwrap().as_deref(),
        Some("Text ![](attachments/pic%202.jpg)")
    );
}

/// The renamed attachment's link reads as pull would write it for the new
/// name, text and all (the link push takes for the attachment), and only
/// that file's links change: `x.png` renamed leaves `x.png.pdf` alone.
#[test]
fn a_renamed_attachments_link_is_rewritten_whole_and_no_other() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let dir = tmp.path();
    write_vault_file(dir, "Notes/attachments/x.png", "mine");
    write_vault_file(dir, "Notes/attachments/x.png.pdf", "mine too");
    write_vault_file(dir, "Recipes/attachments/x.png", "someone else's");
    let text = "![x.png](attachments/x.png)\n[x.png.pdf](attachments/x.png.pdf)\nSee attachments/x.png.pdf too.";
    write_vault_file(dir, "Recipes/Tracked.md", text);
    write_base_copy(dir, "REC1", text).unwrap();
    let entry = |file: &str| AttachmentEntry {
        file: file.into(),
        media_record_name: "MEDIA".into(),
        media_file_checksum: "abc".into(),
        note_record_name: "REC1".into(),
    };
    let mut attachments = IndexMap::from([
        ("ATT1".to_owned(), entry("Notes/attachments/x.png")),
        ("ATT2".to_owned(), entry("Notes/attachments/x.png.pdf")),
    ]);
    relocate_note_attachments(dir, "REC1", "Recipes/Tracked.md", &mut attachments).unwrap();
    assert_eq!(attachments["ATT1"].file, "Recipes/attachments/x 2.png");
    assert_eq!(attachments["ATT2"].file, "Recipes/attachments/x.png.pdf");
    let rewritten =
        "![x 2.png](attachments/x%202.png)\n[x.png.pdf](attachments/x.png.pdf)\nSee attachments/x.png.pdf too.";
    assert_eq!(read(dir, "Recipes/Tracked.md"), rewritten);
    assert_eq!(read_base_copy(dir, "REC1").unwrap().as_deref(), Some(rewritten));
    assert_eq!(read(dir, "Recipes/attachments/x.png.pdf"), "mine too");
}

/// A note's attachment file that is gone from where it was is taken to be
/// the file of that name already in the new folder's `attachments/` (a
/// folder directory renamed with everything in it) only when no other
/// attachment tracks that file: another note's is not this one's.
#[test]
fn a_missing_attachment_does_not_adopt_another_notes_file_of_the_same_name() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let dir = tmp.path();
    write_vault_file(dir, "Recipes/attachments/pic.jpg", "the other note's");
    write_vault_file(dir, "Recipes/Tracked.md", "Text ![pic.jpg](attachments/pic.jpg)");
    let entry = |file: &str, note: &str| AttachmentEntry {
        file: file.into(),
        media_record_name: "MEDIA".into(),
        media_file_checksum: "abc".into(),
        note_record_name: note.into(),
    };
    let mut attachments = IndexMap::from([
        ("ATT1".to_owned(), entry("Notes/attachments/pic.jpg", "REC1")),
        ("ATT2".to_owned(), entry("Recipes/attachments/pic.jpg", "REC2")),
    ]);
    relocate_note_attachments(dir, "REC1", "Recipes/Tracked.md", &mut attachments).unwrap();
    assert_eq!(attachments["ATT1"].file, "Notes/attachments/pic.jpg");
    assert_eq!(attachments["ATT2"].file, "Recipes/attachments/pic.jpg");

    // With nothing else tracking it, it is this note's, moved with its folder.
    attachments.shift_remove("ATT2");
    relocate_note_attachments(dir, "REC1", "Recipes/Tracked.md", &mut attachments).unwrap();
    assert_eq!(attachments["ATT1"].file, "Recipes/attachments/pic.jpg");
}
