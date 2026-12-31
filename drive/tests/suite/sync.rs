//! The engine end to end against the in-memory Drive of `common`.

use crate::common;

use std::fs;

use common::{Bed, MidOp};
use icloud_drive::engine::{Error, Fetched};
use icloud_drive::local;
use icloud_drive::remote::{self, ROOT_ID, Remote};
use icloud_drive::state::State;

#[test]
fn the_first_sync_brings_both_sides_together() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    bed.cloud.file(&docs.id, "a.txt", "from icloud", bed.time());
    bed.cloud.file(ROOT_ID, "empty.txt", "", bed.time());
    bed.write("mine/b.txt", "from here");
    bed.settle();
    assert_eq!(bed.read("Docs/a.txt").as_deref(), Some("from icloud"));
    assert_eq!(bed.read("empty.txt").as_deref(), Some(""));
    assert_eq!(bed.cloud.text("mine/b.txt").as_deref(), Some("from here"));
}

#[test]
fn a_downloaded_file_keeps_iclouds_date() {
    let bed = Bed::new();
    bed.cloud.file(ROOT_ID, "a.txt", "x", 1_700_000_000_000);
    bed.settle();
    let entry = local::stat(&bed.root().join("a.txt")).unwrap().unwrap();
    assert_eq!(entry.mtime_ns, 1_700_000_000_000 * 1_000_000);
}

#[test]
fn an_edit_on_either_side_reaches_the_other_and_keeps_the_id() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    bed.cloud.edit(&a.id, "two from icloud", bed.time());
    bed.settle();
    assert_eq!(bed.read("a.txt").as_deref(), Some("two from icloud"));
    bed.write("a.txt", "three from here");
    bed.settle();
    assert_eq!(bed.cloud.text("a.txt").as_deref(), Some("three from here"));
    assert_eq!(bed.cloud.id_at("a.txt").as_deref(), Some(a.id.as_str()));
}

#[test]
fn edits_on_both_sides_keep_both_files() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    bed.cloud.edit(&a.id, "icloud's", bed.time());
    bed.write("a.txt", "mine");
    bed.settle();
    assert_eq!(bed.read("a.txt").as_deref(), Some("icloud's"));
    let copy = bed
        .local_paths()
        .into_iter()
        .find(|p| p.contains("conflicted copy desk"))
        .expect("a conflicted copy");
    assert!(copy.starts_with("a (") && copy.ends_with(").txt"), "{copy}");
    assert_eq!(bed.read(&copy).as_deref(), Some("mine"));
    assert_eq!(bed.cloud.text(&copy).as_deref(), Some("mine"));
}

#[test]
fn an_icloud_edit_its_size_and_date_hide_still_keeps_both_files() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    // Same size, same date (a copy that kept its time): only the etag shows it.
    bed.cloud.edit(&a.id, "ONE", a.mtime_ms);
    bed.write("a.txt", "mine");
    bed.settle();
    assert_eq!(bed.read("a.txt").as_deref(), Some("ONE"));
    let copy = bed
        .local_paths()
        .into_iter()
        .find(|p| p.contains("conflicted copy desk"))
        .expect("a conflicted copy");
    assert_eq!(bed.read(&copy).as_deref(), Some("mine"));
    assert_eq!(bed.cloud.text(&copy).as_deref(), Some("mine"));
}

#[test]
fn a_removal_goes_to_the_other_sides_trash() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    let b = bed.cloud.file(ROOT_ID, "b.txt", "two", bed.time());
    bed.settle();
    fs::remove_file(bed.root().join("a.txt")).unwrap();
    bed.cloud.remove(&b.id);
    bed.settle();
    assert!(bed.cloud.0.borrow().trashed.contains(&a.id));
    assert_eq!(
        fs::read_to_string(bed.dir.path().join("Trash/files/b.txt")).unwrap(),
        "two"
    );
    assert!(bed.local_paths().is_empty());
}

#[test]
fn an_edit_beats_a_removal() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    let b = bed.cloud.file(ROOT_ID, "b.txt", "one", bed.time());
    bed.settle();
    // Removed in iCloud, edited here: it goes back up.
    bed.cloud.remove(&a.id);
    bed.write("a.txt", "edited here");
    // Removed here, edited in iCloud: it comes back down.
    fs::remove_file(bed.root().join("b.txt")).unwrap();
    bed.cloud.edit(&b.id, "edited there", bed.time());
    bed.settle();
    assert_eq!(bed.cloud.text("a.txt").as_deref(), Some("edited here"));
    assert_eq!(bed.read("b.txt").as_deref(), Some("edited there"));
}

#[test]
fn a_rename_or_move_here_is_not_an_upload() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    bed.cloud.file(&docs.id, "in.txt", "inside", bed.time());
    bed.settle();
    let uploads = bed.cloud.0.borrow().uploads;
    fs::create_dir_all(bed.root().join("new/deeper")).unwrap();
    fs::rename(bed.root().join("a.txt"), bed.root().join("new/deeper/b.txt")).unwrap();
    fs::rename(bed.root().join("Docs"), bed.root().join("Papers")).unwrap();
    bed.settle();
    assert_eq!(
        bed.cloud.0.borrow().uploads,
        uploads,
        "moves must not send content again"
    );
    assert_eq!(bed.cloud.id_at("new/deeper/b.txt").as_deref(), Some(a.id.as_str()));
    assert_eq!(bed.cloud.id_at("Papers").as_deref(), Some(docs.id.as_str()));
    assert_eq!(bed.cloud.text("Papers/in.txt").as_deref(), Some("inside"));
    assert!(bed.cloud.0.borrow().trashed.is_empty());
}

#[test]
fn a_folder_renamed_here_with_a_file_moved_into_it_stays_one_folder() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "zDocs");
    bed.cloud.file(&docs.id, "in.txt", "inside", bed.time());
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    fs::rename(bed.root().join("zDocs"), bed.root().join("Papers")).unwrap();
    fs::rename(bed.root().join("a.txt"), bed.root().join("Papers/a.txt")).unwrap();
    bed.settle();
    assert_eq!(bed.cloud.id_at("Papers").as_deref(), Some(docs.id.as_str()));
    assert_eq!(bed.cloud.id_at("Papers/a.txt").as_deref(), Some(a.id.as_str()));
    assert_eq!(bed.cloud.paths(), ["Papers", "Papers/a.txt", "Papers/in.txt"]);
}

#[test]
fn a_folder_renamed_in_icloud_with_a_file_moved_into_it_stays_one_folder() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    bed.cloud.file(&docs.id, "in.txt", "inside", bed.time());
    let apple = bed.cloud.file(ROOT_ID, "Apple.txt", "one", bed.time());
    bed.settle();
    bed.cloud.rename_item(&docs.id, "Zed");
    let node = bed.cloud.0.borrow().nodes[&apple.id].clone();
    bed.cloud.move_to(&node, &docs.id).unwrap();
    bed.settle();
    assert_eq!(bed.local_paths(), ["Zed", "Zed/Apple.txt", "Zed/in.txt"]);
    assert_eq!(bed.read("Zed/Apple.txt").as_deref(), Some("one"));
}

#[test]
fn a_rename_in_icloud_is_a_rename_here() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    let a = bed.cloud.file(&docs.id, "a.txt", "one", bed.time());
    bed.settle();
    bed.cloud.rename_item(&docs.id, "Papers");
    bed.cloud.edit(&a.id, "two", bed.time());
    bed.settle();
    assert_eq!(bed.read("Papers/a.txt").as_deref(), Some("two"));
    assert!(!bed.root().join("Docs").exists());
    assert!(!bed.dir.path().join("Trash").exists(), "nothing was trashed");
}

#[test]
fn a_listing_that_fails_stops_the_sync_and_removes_nothing() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    bed.cloud.file(&docs.id, "a.txt", "one", bed.time());
    bed.settle();
    // Something changes below Docs, and its listing comes back broken.
    bed.cloud.file(&docs.id, "b.txt", "two", bed.time());
    bed.cloud.0.borrow_mut().broken_listing = Some(docs.id.clone());
    let result = bed.try_sync(false);
    assert!(
        matches!(result, Err(Error::Remote(remote::Error::Listing { .. }))),
        "{result:?}"
    );
    assert_eq!(bed.read("Docs/a.txt").as_deref(), Some("one"));
    bed.cloud.0.borrow_mut().broken_listing = None;
    bed.settle();
    assert_eq!(bed.read("Docs/b.txt").as_deref(), Some("two"));
}

#[test]
fn many_removals_at_once_wait_to_be_allowed() {
    let bed = Bed::new();
    for n in 0..30 {
        bed.cloud.file(ROOT_ID, &format!("f{n}.txt"), "x", bed.time());
    }
    bed.settle();
    for n in 0..30 {
        fs::remove_file(bed.root().join(format!("f{n}.txt"))).unwrap();
    }
    let result = bed.try_sync(false);
    assert!(
        matches!(
            result,
            Err(Error::TooManyDeletions {
                deletions: 30,
                total: 30
            })
        ),
        "{result:?}"
    );
    assert_eq!(bed.cloud.paths().len(), 30, "nothing was removed");
    // A dry run is how they are looked at: it lists them and removes nothing.
    let looked = bed.run(true, false).unwrap();
    assert_eq!(looked.done.len(), 30, "{:?}", looked.done);
    assert_eq!(bed.cloud.paths().len(), 30);
    bed.try_sync(true).unwrap();
    assert!(bed.cloud.paths().is_empty());
}

#[test]
fn a_missing_folder_is_not_read_as_everything_deleted() {
    let bed = Bed::new();
    bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    fs::remove_dir_all(bed.root()).unwrap();
    assert!(matches!(bed.try_sync(true), Err(Error::FolderMissing(_))));
    assert_eq!(bed.cloud.paths(), ["a.txt"]);
}

#[test]
fn an_emptied_folder_is_not_read_as_everything_deleted_unless_allowed() {
    let bed = Bed::new();
    bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.cloud.file(ROOT_ID, "b.txt", "two", bed.time());
    bed.settle();
    // What an unmounted disk's mount point looks like.
    fs::remove_file(bed.root().join("a.txt")).unwrap();
    fs::remove_file(bed.root().join("b.txt")).unwrap();
    assert!(matches!(bed.try_sync(false), Err(Error::TooManyDeletions { .. })));
    assert_eq!(bed.cloud.paths(), ["a.txt", "b.txt"]);
    bed.try_sync(true).unwrap();
    assert!(bed.cloud.paths().is_empty());
}

#[test]
fn a_file_dated_in_the_future_is_still_sent() {
    let bed = Bed::new();
    bed.write("a.txt", "from another clock");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let later = now.as_millis() as i64 + 3_600_000;
    local::set_mtime(&bed.root().join("a.txt"), later).unwrap();
    let outcome = bed.sync();
    assert!(outcome.pending.is_empty(), "{:?}", outcome.pending);
    assert_eq!(bed.cloud.text("a.txt").as_deref(), Some("from another clock"));
}

#[test]
fn unchanged_folders_are_not_listed_again() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    let other = bed.cloud.folder(ROOT_ID, "Other");
    bed.cloud.file(&docs.id, "a.txt", "one", bed.time());
    bed.cloud.file(&other.id, "b.txt", "two", bed.time());
    bed.settle();
    let before = bed.cloud.0.borrow().listings;
    bed.sync();
    assert_eq!(bed.cloud.0.borrow().listings - before, 1, "only the top folder");
    bed.cloud.file(&docs.id, "c.txt", "three", bed.time());
    let before = bed.cloud.0.borrow().listings;
    bed.sync();
    assert_eq!(bed.cloud.0.borrow().listings - before, 2, "the top folder and Docs");
    assert_eq!(bed.read("Docs/c.txt").as_deref(), Some("three"));
}

#[test]
fn a_package_is_left_alone_and_reported() {
    let bed = Bed::new();
    let doc = bed.cloud.file(ROOT_ID, "letter.pages", "bundle", bed.time());
    bed.cloud.0.borrow_mut().packages.push(doc.id.clone());
    bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    let outcome = bed.sync();
    assert!(outcome.problems.is_empty());
    let again = bed.sync();
    assert!(again.done.is_empty(), "{:?}", again.done);
    assert!(
        again.skipped.iter().any(|s| s.starts_with("letter.pages")),
        "{:?}",
        again.skipped
    );
    assert_eq!(bed.local_paths(), ["a.txt"]);
    assert_eq!(bed.cloud.paths(), ["a.txt", "letter.pages"]);
}

#[test]
fn a_folder_removed_here_takes_its_contents_to_recently_deleted_as_one() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    bed.cloud.file(&docs.id, "a.txt", "one", bed.time());
    bed.cloud.file(ROOT_ID, "keep.txt", "k", bed.time());
    bed.settle();
    fs::remove_dir_all(bed.root().join("Docs")).unwrap();
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["keep.txt"]);
}

#[test]
fn a_file_changed_while_a_removal_was_planned_is_kept() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    bed.cloud.file(&docs.id, "a.txt", "one", bed.time());
    bed.settle();
    bed.cloud.remove(&docs.id);
    bed.write("Docs/new.txt", "made here meanwhile");
    bed.settle();
    assert_eq!(bed.cloud.text("Docs/new.txt").as_deref(), Some("made here meanwhile"));
    assert_eq!(bed.local_paths(), ["Docs", "Docs/new.txt"]);
}

#[test]
fn a_same_size_edit_or_a_rename_in_icloud_is_seen_though_no_folder_etag_changes() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    let deep = bed.cloud.folder(&docs.id, "deep");
    let a = bed.cloud.file(&deep.id, "a.txt", "one", bed.time());
    let b = bed.cloud.file(&deep.id, "b.txt", "bee", bed.time());
    bed.settle();
    bed.cloud.edit(&a.id, "two", bed.time());
    bed.cloud.rename_item(&b.id, "c.txt");
    bed.settle();
    assert_eq!(bed.read("Docs/deep/a.txt").as_deref(), Some("two"));
    assert_eq!(bed.read("Docs/deep/c.txt").as_deref(), Some("bee"));
}

#[test]
fn when_the_feed_starts_over_everything_is_listed_again() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    let a = bed.cloud.file(&docs.id, "a.txt", "one", bed.time());
    bed.settle();
    bed.cloud.edit(&a.id, "two", bed.time());
    bed.cloud.0.borrow_mut().feed_expired = true;
    bed.settle();
    assert_eq!(bed.read("Docs/a.txt").as_deref(), Some("two"));
}

#[test]
fn a_synced_file_that_becomes_unsyncable_is_left_alone_on_both_sides() {
    let bed = Bed::new();
    bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.cloud.file(ROOT_ID, "b.txt", "two", bed.time());
    bed.settle();
    // a.txt becomes a link; "B.txt" appears beside b.txt (one name to iCloud).
    fs::remove_file(bed.root().join("a.txt")).unwrap();
    std::os::unix::fs::symlink("b.txt", bed.root().join("a.txt")).unwrap();
    bed.write("B.txt", "capital");
    let outcome = bed.sync();
    assert!(outcome.done.is_empty(), "{:?}", outcome.done);
    assert_eq!(bed.cloud.paths(), ["a.txt", "b.txt"]);
    assert!(bed.cloud.0.borrow().trashed.is_empty());
    assert_eq!(outcome.skipped.len(), 3, "{:?}", outcome.skipped);
}

#[test]
fn a_replace_whose_listing_fails_is_still_recorded_and_makes_no_conflict() {
    let bed = Bed::new();
    bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    bed.write("a.txt", "two from here");
    bed.cloud.0.borrow_mut().listing_fails_after_replace = true;
    let outcome = bed.try_sync(false).unwrap();
    assert_eq!(outcome.problems.len(), 1, "{:?}", outcome.problems);
    assert_eq!(bed.cloud.text("a.txt").as_deref(), Some("two from here"));
    bed.cloud.0.borrow_mut().listing_fails_after_replace = false;
    let uploads = bed.cloud.0.borrow().uploads;
    bed.settle();
    assert_eq!(bed.local_paths(), ["a.txt"], "no conflicted copy");
    assert_eq!(bed.cloud.0.borrow().uploads, uploads, "not sent again");
}

#[test]
fn a_download_that_was_not_recorded_makes_no_conflict() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    let at = bed.time();
    bed.cloud.edit(&a.id, "two from icloud", at);
    // What a sync stopped between putting the file in place and recording it leaves.
    fs::write(bed.root().join("a.txt"), "two from icloud").unwrap();
    local::set_mtime(&bed.root().join("a.txt"), at).unwrap();
    bed.settle();
    assert_eq!(bed.local_paths(), ["a.txt"], "no conflicted copy");
    assert_eq!(bed.read("a.txt").as_deref(), Some("two from icloud"));
}

#[test]
fn what_is_not_synced_is_kept_for_status_and_a_package_that_goes_is_dropped() {
    let bed = Bed::new();
    let doc = bed.cloud.file(ROOT_ID, "letter.pages", "bundle", bed.time());
    bed.cloud.0.borrow_mut().packages.push(doc.id.clone());
    bed.cloud.file(ROOT_ID, ".hidden", "h", bed.time());
    bed.write("a.txt", "one");
    std::os::unix::fs::symlink("a.txt", bed.root().join("link")).unwrap();
    bed.sync();
    assert_eq!(bed.not_synced(), [".hidden", "letter.pages", "link"]);
    bed.cloud.remove(&doc.id);
    fs::remove_file(bed.root().join("link")).unwrap();
    bed.sync();
    assert_eq!(bed.not_synced(), [".hidden"]);
}

#[test]
fn a_folder_removed_here_stays_in_icloud_while_it_holds_something_never_synced() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    bed.cloud.file(&docs.id, "a.txt", "one", bed.time());
    bed.cloud.file(&docs.id, ".hidden", "h", bed.time());
    bed.cloud.file(ROOT_ID, "keep.txt", "k", bed.time());
    bed.settle_paths(&["Docs", "Docs/.hidden", "Docs/a.txt", "keep.txt"]);
    fs::remove_dir_all(bed.root().join("Docs")).unwrap();
    bed.settle_paths(&["Docs", "Docs/.hidden", "keep.txt"]);
    assert_eq!(bed.local_paths(), ["Docs", "keep.txt"]);
}

#[test]
fn a_file_moved_into_a_folder_both_sides_made_does_not_stop_the_sync() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    // Offline: a phone makes "Trip", and so does this computer, which also
    // moves a synced file into it.
    bed.cloud.folder(ROOT_ID, "Trip");
    fs::create_dir(bed.root().join("Trip")).unwrap();
    fs::rename(bed.root().join("a.txt"), bed.root().join("Trip/a.txt")).unwrap();
    bed.write("other.txt", "unrelated");
    bed.settle();
    assert_eq!(bed.cloud.id_at("Trip/a.txt").as_deref(), Some(a.id.as_str()));
    assert_eq!(bed.cloud.text("other.txt").as_deref(), Some("unrelated"));
    assert!(bed.cloud.0.borrow().trashed.is_empty());
}

#[test]
fn a_file_moved_into_a_folder_icloud_replaced_does_not_stop_the_sync() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    bed.cloud.file(&docs.id, "in.txt", "inside", bed.time());
    bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    // In iCloud the folder is removed and another of its name made; here a
    // synced file is moved into the folder meanwhile.
    bed.cloud.remove(&docs.id);
    let again = bed.cloud.folder(ROOT_ID, "Docs");
    bed.cloud.file(&again.id, "new.txt", "new", bed.time());
    fs::rename(bed.root().join("a.txt"), bed.root().join("Docs/a.txt")).unwrap();
    bed.write("other.txt", "unrelated");
    bed.settle();
    assert_eq!(bed.cloud.text("other.txt").as_deref(), Some("unrelated"));
    assert_eq!(bed.cloud.text("Docs/a.txt").as_deref(), Some("one"));
    assert_eq!(bed.read("Docs/a.txt").as_deref(), Some("one"));
    assert_eq!(bed.read("Docs/new.txt").as_deref(), Some("new"));
}

#[test]
fn a_folder_replaced_by_a_file_here_leaves_nothing_for_later() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    let a = bed.cloud.file(&docs.id, "a.txt", "one", bed.time());
    bed.settle();
    fs::remove_dir_all(bed.root().join("Docs")).unwrap();
    bed.write("Docs", "now a file");
    // No "Not a directory" problem for the file that was in the folder.
    bed.settle();
    assert!(bed.cloud.0.borrow().trashed.contains(&a.id));
    let copy = bed
        .local_paths()
        .into_iter()
        .find(|p| p.contains("conflicted copy desk"))
        .expect("the file is kept beside iCloud's folder");
    assert_eq!(bed.cloud.text(&copy).as_deref(), Some("now a file"));
}

#[test]
fn a_move_icloud_refuses_is_left_alone_and_shown_while_the_rest_syncs() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    fs::rename(bed.root().join("a.txt"), bed.root().join("b.txt")).unwrap();
    bed.write("other.txt", "unrelated");
    bed.cloud.0.borrow_mut().refuses_moves = true;
    for _ in 0..2 {
        let outcome = bed.try_sync(false).unwrap();
        assert_eq!(outcome.problems.len(), 1, "{:?}", outcome.problems);
        assert!(
            outcome.problems[0].contains("NAME_NOT_ALLOWED"),
            "{:?}",
            outcome.problems
        );
        // Everything else is synced; the file is neither removed in iCloud
        // nor sent again under its new name.
        assert_eq!(bed.cloud.text("other.txt").as_deref(), Some("unrelated"));
        assert_eq!(bed.cloud.paths(), ["a.txt", "other.txt"]);
        assert_eq!(bed.local_paths(), ["b.txt", "other.txt"]);
        assert!(bed.cloud.0.borrow().trashed.is_empty());
        // And `status` says so.
        let state = State::open(&bed.dir.path().join("state")).unwrap();
        let shown = state.not_synced().unwrap();
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert_eq!(shown[0].0, "b.txt");
        assert!(
            shown[0].1.starts_with("it could not be moved or renamed in iCloud: ")
                && shown[0].1.contains("NAME_NOT_ALLOWED"),
            "{shown:?}"
        );
        assert!(
            outcome.skipped.iter().any(|s| s.starts_with("b.txt: ")),
            "{:?}",
            outcome.skipped
        );
    }
    // Once iCloud takes it, it is the same file under its new name.
    bed.cloud.0.borrow_mut().refuses_moves = false;
    bed.settle();
    assert_eq!(bed.cloud.id_at("b.txt").as_deref(), Some(a.id.as_str()));
    assert!(bed.not_synced().is_empty());
}

#[test]
fn a_move_that_fails_for_want_of_a_network_ends_the_sync() {
    let bed = Bed::new();
    bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    fs::rename(bed.root().join("a.txt"), bed.root().join("b.txt")).unwrap();
    bed.write("other.txt", "unrelated");
    bed.cloud.0.borrow_mut().moves_offline = true;
    let result = bed.try_sync(false);
    assert!(
        matches!(
            result,
            Err(Error::Remote(remote::Error::Session(icloud_session::Error::Offline(_))))
        ),
        "{result:?}"
    );
    assert_eq!(bed.cloud.paths(), ["a.txt"], "nothing went on without the move");
    assert!(bed.not_synced().is_empty());
    bed.cloud.0.borrow_mut().moves_offline = false;
    bed.settle();
}

#[test]
fn a_move_here_that_stopped_half_way_in_icloud_is_finished_not_undone() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    let uploads = bed.cloud.0.borrow().uploads;
    fs::rename(bed.root().join("a.txt"), bed.root().join("Docs/b.txt")).unwrap();
    // The move into the folder is done; the rename is not.
    bed.cloud.0.borrow_mut().rename_fails_once = true;
    let outcome = bed.try_sync(false).unwrap();
    assert_eq!(outcome.problems.len(), 1, "{:?}", outcome.problems);
    assert_eq!(bed.cloud.paths(), ["Docs", "Docs/a.txt"]);
    assert_eq!(bed.local_paths(), ["Docs", "Docs/b.txt"]);
    bed.settle();
    assert_eq!(bed.local_paths(), ["Docs", "Docs/b.txt"], "the rename here stands");
    assert_eq!(bed.cloud.id_at("Docs/b.txt").as_deref(), Some(a.id.as_str()));
    assert_eq!(bed.cloud.0.borrow().nodes[&a.id].parent, docs.id);
    assert_eq!(bed.cloud.0.borrow().uploads, uploads);
    assert!(bed.cloud.0.borrow().trashed.is_empty());
}

#[test]
fn a_file_that_goes_while_its_stale_replace_is_refused_is_one_files_problem() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    bed.cloud.edit(&a.id, "ONE", a.mtime_ms);
    bed.write("a.txt", "mine");
    bed.write("other.txt", "unrelated");
    bed.cloud.0.borrow_mut().stale_removes = Some(bed.root().join("a.txt"));
    let outcome = bed.try_sync(false).unwrap();
    assert_eq!(outcome.problems.len(), 1, "{:?}", outcome.problems);
    assert_eq!(bed.cloud.text("other.txt").as_deref(), Some("unrelated"));
}

#[test]
fn a_file_renamed_and_edited_in_icloud_arrives_with_its_edit() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    bed.cloud.rename_item(&a.id, "b.txt");
    bed.cloud.edit(&a.id, "two from icloud", bed.time());
    bed.settle();
    assert_eq!(bed.read("b.txt").as_deref(), Some("two from icloud"));
    assert_eq!(bed.local_paths(), ["b.txt"]);
}

#[test]
fn a_file_renamed_here_and_edited_in_icloud_gets_the_edit() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    fs::rename(bed.root().join("a.txt"), bed.root().join("b.txt")).unwrap();
    bed.cloud.edit(&a.id, "two from icloud", bed.time());
    bed.settle();
    assert_eq!(bed.read("b.txt").as_deref(), Some("two from icloud"));
    assert_eq!(bed.cloud.id_at("b.txt").as_deref(), Some(a.id.as_str()));
    assert_eq!(bed.local_paths(), ["b.txt"]);
}

#[test]
fn a_file_moved_into_a_folder_whose_rename_icloud_refuses_is_not_removed_in_icloud() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "zDocs");
    bed.cloud.file(&docs.id, "in.txt", "inside", bed.time());
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    fs::rename(bed.root().join("zDocs"), bed.root().join("Papers")).unwrap();
    fs::rename(bed.root().join("a.txt"), bed.root().join("Papers/a.txt")).unwrap();
    bed.cloud.0.borrow_mut().refuses_moves = true;
    for _ in 0..2 {
        bed.try_sync(false).unwrap();
        assert!(
            bed.cloud.0.borrow().trashed.is_empty(),
            "{:?}",
            bed.cloud.0.borrow().trashed
        );
        assert_eq!(bed.cloud.paths(), ["a.txt", "zDocs", "zDocs/in.txt"]);
    }
    bed.cloud.0.borrow_mut().refuses_moves = false;
    bed.settle();
    assert_eq!(bed.cloud.id_at("Papers/a.txt").as_deref(), Some(a.id.as_str()));
}

#[test]
fn a_half_done_move_of_a_file_moved_again_here_goes_where_it_is_now() {
    let bed = Bed::new();
    bed.cloud.folder(ROOT_ID, "Docs");
    bed.cloud.folder(ROOT_ID, "Other");
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    fs::rename(bed.root().join("a.txt"), bed.root().join("Docs/b.txt")).unwrap();
    bed.cloud.0.borrow_mut().rename_fails_once = true;
    bed.try_sync(false).unwrap();
    assert_eq!(bed.cloud.paths(), ["Docs", "Docs/a.txt", "Other"]);
    fs::rename(bed.root().join("Docs/b.txt"), bed.root().join("Other/c.txt")).unwrap();
    bed.settle();
    assert_eq!(bed.local_paths(), ["Docs", "Other", "Other/c.txt"]);
    assert_eq!(bed.cloud.id_at("Other/c.txt").as_deref(), Some(a.id.as_str()));
}

#[test]
fn a_file_renamed_in_icloud_over_one_removed_there_is_not_sent_back_under_its_old_name() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    let b = bed.cloud.file(ROOT_ID, "b.txt", "two", bed.time());
    bed.settle();
    bed.cloud.remove(&b.id);
    bed.cloud.rename_item(&a.id, "b.txt");
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["b.txt"]);
    assert_eq!(bed.read("b.txt").as_deref(), Some("one"));
}

#[test]
fn a_folder_renamed_in_icloud_over_one_removed_there_leaves_no_folder_behind() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    bed.cloud.file(&docs.id, "old.txt", "old", bed.time());
    let papers = bed.cloud.folder(ROOT_ID, "Papers");
    bed.cloud.file(&papers.id, "x.txt", "x", bed.time());
    bed.settle();
    bed.cloud.remove(&docs.id);
    bed.cloud.rename_item(&papers.id, "Docs");
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["Docs", "Docs/x.txt"]);
}

#[test]
fn a_file_removed_here_while_its_stale_replace_is_refused_comes_back_as_icloud_has_it() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    // iCloud's edit shows in nothing but the etag; the file here is edited,
    // then goes just as its replace is refused, so it cannot be set aside.
    bed.cloud.edit(&a.id, "ONE", a.mtime_ms);
    bed.write("a.txt", "mine");
    bed.cloud.0.borrow_mut().stale_removes = Some(bed.root().join("a.txt"));
    let outcome = bed.try_sync(false).unwrap();
    assert_eq!(outcome.problems.len(), 1, "{:?}", outcome.problems);
    // The row is gone with the refusal, so the missing file is not read as
    // a removal of the version in iCloud that this computer never saw.
    bed.settle();
    assert!(
        bed.cloud.0.borrow().trashed.is_empty(),
        "{:?}",
        bed.cloud.0.borrow().trashed
    );
    assert_eq!(bed.read("a.txt").as_deref(), Some("ONE"));
}

#[test]
fn a_half_done_move_of_a_file_moved_back_here_is_moved_back_in_icloud() {
    let bed = Bed::new();
    bed.cloud.folder(ROOT_ID, "Docs");
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    fs::rename(bed.root().join("a.txt"), bed.root().join("Docs/b.txt")).unwrap();
    bed.cloud.0.borrow_mut().rename_fails_once = true;
    bed.try_sync(false).unwrap();
    fs::rename(bed.root().join("Docs/b.txt"), bed.root().join("a.txt")).unwrap();
    bed.settle();
    assert_eq!(bed.local_paths(), ["Docs", "a.txt"]);
    assert_eq!(bed.cloud.id_at("a.txt").as_deref(), Some(a.id.as_str()));
}

#[test]
fn a_move_icloud_refused_leaves_no_note_to_undo_a_later_move_made_in_icloud() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    // A move here that iCloud refuses outright, then given up on here.
    fs::rename(bed.root().join("a.txt"), bed.root().join("Docs/b.txt")).unwrap();
    bed.cloud.0.borrow_mut().refuses_moves = true;
    bed.try_sync(false).unwrap();
    bed.cloud.0.borrow_mut().refuses_moves = false;
    fs::rename(bed.root().join("Docs/b.txt"), bed.root().join("a.txt")).unwrap();
    // Before any sync sees that, a phone moves the file into the folder.
    let node = bed.cloud.0.borrow().nodes[&a.id].clone();
    bed.cloud.move_to(&node, &docs.id).unwrap();
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["Docs", "Docs/a.txt"], "the phone's move stands");
    assert_eq!(bed.local_paths(), ["Docs", "Docs/a.txt"]);
}

#[test]
fn a_file_moved_into_a_folder_whose_rename_icloud_refuses_and_edited_stays_in_icloud_until_it_can_be_sent() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "zDocs");
    bed.cloud.file(&docs.id, "in.txt", "inside", bed.time());
    bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    fs::rename(bed.root().join("zDocs"), bed.root().join("Papers")).unwrap();
    fs::rename(bed.root().join("a.txt"), bed.root().join("Papers/a.txt")).unwrap();
    bed.write("Papers/a.txt", "edited after the move");
    bed.cloud.0.borrow_mut().refuses_moves = true;
    for _ in 0..2 {
        bed.try_sync(false).unwrap();
        assert!(
            bed.cloud.0.borrow().trashed.is_empty(),
            "{:?}",
            bed.cloud.0.borrow().trashed
        );
        assert_eq!(bed.cloud.paths(), ["a.txt", "zDocs", "zDocs/in.txt"]);
    }
    // Once the folder's move goes through, the usual rule: the old file is
    // removed in iCloud and the edited one sent as new.
    bed.cloud.0.borrow_mut().refuses_moves = false;
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["Papers", "Papers/a.txt", "Papers/in.txt"]);
    assert_eq!(bed.cloud.text("Papers/a.txt").as_deref(), Some("edited after the move"));
}

#[test]
fn a_replace_that_was_not_recorded_makes_no_conflict() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    bed.write("a.txt", "two from here");
    // What a sync stopped between iCloud taking the new content and the
    // state recording it leaves: iCloud dates it at the replace.
    let at = bed.time();
    bed.cloud.edit(&a.id, "two from here", at);
    bed.settle();
    assert_eq!(bed.local_paths(), ["a.txt"], "no conflicted copy");
    assert_eq!(bed.cloud.text("a.txt").as_deref(), Some("two from here"));
}

#[test]
fn a_file_put_here_that_icloud_has_with_another_date_is_one_file() {
    let bed = Bed::new();
    bed.cloud.file(ROOT_ID, "a.txt", "the same", bed.time());
    bed.cloud.file(ROOT_ID, "b.txt", "theirs!!", bed.time());
    bed.write("a.txt", "the same");
    bed.write("b.txt", "mine!!!!");
    bed.settle();
    assert_eq!(bed.read("a.txt").as_deref(), Some("the same"));
    let copies: Vec<String> = bed
        .local_paths()
        .into_iter()
        .filter(|p| p.contains("conflicted copy"))
        .collect();
    assert_eq!(copies.len(), 1, "only the file that differs is kept twice: {copies:?}");
    assert_eq!(bed.read(&copies[0]).as_deref(), Some("mine!!!!"));
    assert_eq!(bed.read("b.txt").as_deref(), Some("theirs!!"));
}

#[test]
fn a_file_moved_in_icloud_into_a_folder_renamed_here_lands_in_it_once() {
    for renamed in ["Papers", "docs"] {
        let bed = Bed::new();
        let docs = bed.cloud.folder(ROOT_ID, "Docs");
        let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
        bed.settle();
        fs::rename(bed.root().join("Docs"), bed.root().join(renamed)).unwrap();
        let node = bed.cloud.0.borrow().nodes[&a.id].clone();
        bed.cloud.move_to(&node, &docs.id).unwrap();
        bed.settle();
        let inside = format!("{renamed}/a.txt");
        assert_eq!(bed.cloud.paths(), [renamed, inside.as_str()], "no second folder");
        assert_eq!(bed.read(&inside).as_deref(), Some("one"));
    }
}

#[test]
fn a_file_renamed_here_with_a_new_one_in_its_place_keeps_its_identity() {
    for moved_there in [false, true] {
        let bed = Bed::new();
        let docs = bed.cloud.folder(ROOT_ID, "Docs");
        let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
        bed.settle();
        fs::rename(bed.root().join("a.txt"), bed.root().join("b.txt")).unwrap();
        bed.write("a.txt", "a new file");
        if moved_there {
            // iCloud's move wins over the rename here, as when nothing new
            // took the old name.
            let node = bed.cloud.0.borrow().nodes[&a.id].clone();
            bed.cloud.move_to(&node, &docs.id).unwrap();
        }
        bed.settle();
        let (moved, at) = if moved_there {
            (["Docs", "Docs/a.txt", "a.txt"], "Docs/a.txt")
        } else {
            (["Docs", "a.txt", "b.txt"], "b.txt")
        };
        assert_eq!(bed.cloud.paths(), moved);
        assert_eq!(bed.cloud.id_at(at).as_deref(), Some(a.id.as_str()), "{at}");
        assert_eq!(bed.cloud.text(at).as_deref(), Some("one"));
        assert_eq!(bed.cloud.text("a.txt").as_deref(), Some("a new file"));
    }
}

#[test]
fn a_folder_made_on_both_sides_under_names_of_another_case_is_one_folder() {
    let bed = Bed::new();
    bed.write("keep.txt", "k");
    bed.settle();
    let q = bed.cloud.folder(ROOT_ID, "photos");
    bed.cloud.file(&q.id, "there.txt", "from icloud", bed.time());
    bed.write("Photos/here.txt", "from here");
    bed.settle();
    assert_eq!(
        bed.cloud.paths(),
        ["keep.txt", "photos", "photos/here.txt", "photos/there.txt"]
    );
    assert_eq!(bed.cloud.id_at("photos").as_deref(), Some(q.id.as_str()));
}

#[test]
fn a_file_renamed_here_by_case_and_edited_on_both_sides_keeps_both_under_two_names() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "c.md", "one", bed.time());
    bed.settle();
    bed.write("c.md", "mine");
    bed.cloud.edit(&a.id, "theirs", bed.time());
    fs::rename(bed.root().join("c.md"), bed.root().join("C.MD")).unwrap();
    bed.settle();
    // Not "c.md" and "C.MD", which iCloud takes as one name.
    let paths = bed.cloud.paths();
    assert_eq!(paths.len(), 2, "{paths:?}");
    assert_eq!(bed.cloud.text("c.md").as_deref(), Some("theirs"));
    let copy = paths
        .iter()
        .find(|p| p.contains("conflicted copy"))
        .expect("a conflicted copy");
    assert_eq!(bed.cloud.text(copy).as_deref(), Some("mine"));
}

fn move_there(bed: &Bed, id: &str, parent: &str) {
    let node = bed.cloud.0.borrow().nodes[id].clone();
    bed.cloud.move_to(&node, parent).unwrap();
}

#[test]
fn a_file_moved_here_into_a_folder_icloud_renamed_meanwhile_follows_it() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    let a = bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    fs::rename(bed.root().join("a.txt"), bed.root().join("Docs/a.txt")).unwrap();
    bed.cloud.rename_item(&docs.id, "Papers");
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["Papers", "Papers/a.txt"]);
    assert_eq!(bed.cloud.id_at("Papers/a.txt").as_deref(), Some(a.id.as_str()));
}

#[test]
fn a_file_moved_here_into_a_new_folder_where_one_moved_away_reports_no_failure() {
    let bed = Bed::new();
    bed.cloud.folder(ROOT_ID, "Q");
    let c = bed.cloud.file(ROOT_ID, "c.md", "one", bed.time());
    bed.settle();
    fs::create_dir(bed.root().join("r")).unwrap();
    fs::rename(bed.root().join("Q"), bed.root().join("r/Q")).unwrap();
    fs::create_dir(bed.root().join("Q")).unwrap();
    fs::rename(bed.root().join("c.md"), bed.root().join("Q/c.md")).unwrap();
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["Q", "Q/c.md", "r", "r/Q"]);
    assert_eq!(bed.cloud.id_at("Q/c.md").as_deref(), Some(c.id.as_str()));
}

#[test]
fn a_file_renamed_in_icloud_onto_a_name_of_another_case_here_keeps_both() {
    let bed = Bed::new();
    let d = bed.cloud.file(ROOT_ID, "d", "one", bed.time());
    bed.settle();
    bed.write("A.TXT", "made here");
    bed.cloud.rename_item(&d.id, "a.txt");
    bed.settle();
    assert_eq!(bed.cloud.text("a.txt").as_deref(), Some("one"));
    assert_eq!(bed.cloud.id_at("a.txt").as_deref(), Some(d.id.as_str()));
    let paths = bed.cloud.paths();
    assert_eq!(paths.len(), 2, "{paths:?}");
    let copy = paths
        .iter()
        .find(|p| p.contains("conflicted copy"))
        .expect("a conflicted copy");
    assert_eq!(bed.cloud.text(copy).as_deref(), Some("made here"));
}

#[test]
fn a_file_renamed_here_onto_a_name_of_another_case_in_icloud_is_not_sent_beside_it() {
    let bed = Bed::new();
    bed.cloud.file(ROOT_ID, "d", "one", bed.time());
    bed.settle();
    bed.cloud.file(ROOT_ID, "a.txt", "made there", bed.time());
    fs::rename(bed.root().join("d"), bed.root().join("A.TXT")).unwrap();
    bed.settle();
    let paths = bed.cloud.paths();
    assert!(!paths.iter().any(|p| p == "A.TXT"), "{paths:?}");
    assert_eq!(bed.cloud.text("a.txt").as_deref(), Some("made there"));
    assert_eq!(bed.local_paths(), paths);
    assert!(
        paths.iter().any(|p| bed.cloud.text(p).as_deref() == Some("one")),
        "{paths:?}"
    );
}

#[test]
fn two_folders_each_moved_into_the_other_follow_icloud() {
    let bed = Bed::new();
    let q = bed.cloud.folder(ROOT_ID, "Q");
    bed.cloud.file(&q.id, "q.txt", "in Q", bed.time());
    let r = bed.cloud.folder(ROOT_ID, "r");
    bed.cloud.file(&r.id, "r.txt", "in r", bed.time());
    bed.settle();
    // Here Q goes into r; in iCloud r goes into Q.
    fs::rename(bed.root().join("Q"), bed.root().join("r/Q")).unwrap();
    move_there(&bed, &r.id, &q.id);
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["Q", "Q/q.txt", "Q/r", "Q/r/r.txt"]);
    assert!(bed.cloud.0.borrow().trashed.is_empty());
}

#[test]
fn two_folders_each_moved_into_the_other_with_a_new_one_in_the_place_of_one_still_follow_icloud() {
    let bed = Bed::new();
    let q = bed.cloud.folder(ROOT_ID, "Q");
    bed.cloud.file(&q.id, "q.txt", "in Q", bed.time());
    let r = bed.cloud.folder(ROOT_ID, "r");
    bed.cloud.file(&r.id, "r.txt", "in r", bed.time());
    bed.settle();
    // Here Q goes into r, and a new Q takes its place; in iCloud r goes
    // into Q. The move here cannot be undone onto the new Q.
    fs::rename(bed.root().join("Q"), bed.root().join("r/Q")).unwrap();
    bed.write("Q/new.txt", "new");
    move_there(&bed, &r.id, &q.id);
    bed.sync();
    bed.settle();
    let mut texts: Vec<String> = bed.local_tree().into_values().flatten().collect();
    texts.sort();
    assert_eq!(texts, ["in Q", "in r", "new"]);
    assert_eq!(bed.cloud.text("Q/r/r.txt").as_deref(), Some("in r"));
    assert!(bed.cloud.0.borrow().trashed.is_empty());
}

#[test]
fn a_folder_moved_in_icloud_into_one_that_took_its_name_follows_it() {
    let bed = Bed::new();
    let r = bed.cloud.folder(ROOT_ID, "r");
    bed.cloud.file(&r.id, "in.txt", "inside", bed.time());
    let s = bed.cloud.folder(ROOT_ID, "s");
    bed.settle();
    // In iCloud r goes into s, and s takes the name r: r/r here.
    move_there(&bed, &r.id, &s.id);
    bed.cloud.rename_item(&s.id, "r");
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["r", "r/r", "r/r/in.txt"]);
    assert_eq!(bed.cloud.id_at("r/r").as_deref(), Some(r.id.as_str()));
}

#[test]
fn a_file_moved_here_over_a_removed_one_follows_a_move_in_icloud() {
    let bed = Bed::new();
    bed.cloud.file(ROOT_ID, "a.txt", "a", bed.time());
    let d = bed.cloud.file(ROOT_ID, "d", "d", bed.time());
    let q = bed.cloud.folder(ROOT_ID, "Q");
    bed.settle();
    // Here d replaces a.txt; in iCloud d goes into Q.
    fs::remove_file(bed.root().join("a.txt")).unwrap();
    fs::rename(bed.root().join("d"), bed.root().join("a.txt")).unwrap();
    move_there(&bed, &d.id, &q.id);
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["Q", "Q/d"], "d once, a.txt removed");
    assert_eq!(bed.cloud.id_at("Q/d").as_deref(), Some(d.id.as_str()));
}

#[test]
fn a_file_moved_out_of_a_folder_whose_rename_icloud_refuses_is_not_sent_twice() {
    let bed = Bed::new();
    let r = bed.cloud.folder(ROOT_ID, "r");
    let a = bed.cloud.file(&r.id, "a.txt", "one", bed.time());
    bed.settle();
    fs::rename(bed.root().join("r"), bed.root().join("P")).unwrap();
    fs::rename(bed.root().join("P/a.txt"), bed.root().join("a.txt")).unwrap();
    bed.cloud.0.borrow_mut().refuses_moves = true;
    bed.try_sync(false).unwrap();
    assert_eq!(bed.cloud.paths(), ["r", "r/a.txt"], "a.txt not sent as new");
    bed.cloud.0.borrow_mut().refuses_moves = false;
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["P", "a.txt"]);
    assert_eq!(bed.cloud.id_at("a.txt").as_deref(), Some(a.id.as_str()));
}

#[test]
fn a_folder_icloud_removed_and_made_again_comes_back_in_the_same_sync() {
    let bed = Bed::new();
    let q = bed.cloud.folder(ROOT_ID, "Q");
    let r = bed.cloud.folder(&q.id, "r");
    bed.settle();
    bed.cloud.remove(&r.id);
    bed.cloud.folder(&q.id, "r");
    bed.sync();
    assert_eq!(bed.local_paths(), ["Q", "Q/r"]);
}

#[test]
fn a_file_moved_here_into_a_new_folder_icloud_has_in_another_case_goes_into_that_one() {
    let bed = Bed::new();
    let c = bed.cloud.file(ROOT_ID, "c.md", "one", bed.time());
    bed.settle();
    let made = bed.cloud.folder(ROOT_ID, "s s");
    fs::create_dir(bed.root().join("S S")).unwrap();
    fs::rename(bed.root().join("c.md"), bed.root().join("S S/c.md")).unwrap();
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["s s", "s s/c.md"]);
    assert_eq!(bed.cloud.id_at("s s").as_deref(), Some(made.id.as_str()));
    assert_eq!(bed.cloud.id_at("s s/c.md").as_deref(), Some(c.id.as_str()));
}

#[test]
fn a_folder_icloud_replaced_under_another_case_while_edited_here_is_one_folder() {
    let bed = Bed::new();
    let s = bed.cloud.folder(ROOT_ID, "s s");
    bed.cloud.file(&s.id, "c.md", "one", bed.time());
    bed.settle();
    bed.cloud.remove(&s.id);
    let again = bed.cloud.folder(ROOT_ID, "S S");
    bed.write("s s/c.md", "edited here");
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["S S", "S S/c.md"]);
    assert_eq!(bed.cloud.id_at("S S").as_deref(), Some(again.id.as_str()));
    assert_eq!(bed.cloud.text("S S/c.md").as_deref(), Some("edited here"));
}

#[test]
fn a_conflicted_copy_named_like_one_in_icloud_in_another_case_is_not_put_beside_it() {
    let bed = Bed::new();
    let c = bed.cloud.file(ROOT_ID, "c.md", "one", bed.time());
    bed.settle();
    // Both sides edit c.md; iCloud already has an earlier conflicted copy
    // under the name this one would take, in another case.
    bed.cloud
        .file(ROOT_ID, "C (conflicted copy desk DATE).MD", "older copy", bed.time());
    bed.cloud.edit(&c.id, "theirs", bed.time());
    bed.write("c.md", "mine");
    let date = &icloud_session::time::rfc3339(icloud_session::time::now_ms() / 1000)[..10];
    let older = bed.cloud.id_at("C (conflicted copy desk DATE).MD").unwrap();
    bed.cloud
        .rename_item(&older, &format!("C (conflicted copy desk {date}).MD"));
    bed.settle();
    let paths = bed.cloud.paths();
    assert_eq!(paths.len(), 3, "{paths:?}");
    assert_eq!(bed.local_paths(), paths);
}

#[test]
fn a_file_renamed_in_icloud_onto_a_removed_ones_name_and_moved_here_is_not_sent_twice() {
    let bed = Bed::new();
    bed.cloud.file(ROOT_ID, "b.txt", "b", bed.time());
    let c = bed.cloud.file(ROOT_ID, "c.md", "c", bed.time());
    bed.settle();
    // In iCloud b.txt goes and c.md takes its name; here c.md goes into a new folder.
    let b = bed.cloud.id_at("b.txt").unwrap();
    bed.cloud.remove(&b);
    bed.cloud.rename_item(&c.id, "b.txt");
    fs::create_dir(bed.root().join("P")).unwrap();
    fs::rename(bed.root().join("c.md"), bed.root().join("P/c.md")).unwrap();
    bed.settle();
    let texts: Vec<_> = bed.cloud.tree().into_values().flatten().collect();
    assert_eq!(texts, ["c"], "{:?}", bed.cloud.paths());
}

#[test]
fn a_file_moved_here_into_a_folder_renamed_on_both_sides_follows_icloud_with_no_failure() {
    let bed = Bed::new();
    let r = bed.cloud.folder(ROOT_ID, "r");
    let s = bed.cloud.file(ROOT_ID, "s.txt", "one", bed.time());
    bed.settle();
    fs::rename(bed.root().join("r"), bed.root().join("Q")).unwrap();
    fs::rename(bed.root().join("s.txt"), bed.root().join("Q/s.txt")).unwrap();
    bed.cloud.rename_item(&r.id, "P");
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["P", "P/s.txt"]);
    assert_eq!(bed.cloud.id_at("P/s.txt").as_deref(), Some(s.id.as_str()));
}

#[test]
fn a_file_renamed_in_icloud_to_the_name_of_one_moved_away_here_keeps_both_in_step() {
    let bed = Bed::new();
    let c = bed.cloud.file(ROOT_ID, "c.md", "c", bed.time());
    let d = bed.cloud.file(ROOT_ID, "d", "d", bed.time());
    let q = bed.cloud.folder(ROOT_ID, "Q");
    bed.settle();
    // Here d goes into a new folder; in iCloud into Q, and c.md takes its name.
    fs::create_dir(bed.root().join("r")).unwrap();
    fs::rename(bed.root().join("d"), bed.root().join("r/d")).unwrap();
    move_there(&bed, &d.id, &q.id);
    bed.cloud.rename_item(&c.id, "d");
    let uploads = bed.cloud.0.borrow().uploads;
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["Q", "Q/d", "d", "r"]);
    assert_eq!(bed.cloud.id_at("Q/d").as_deref(), Some(d.id.as_str()));
    assert_eq!(bed.cloud.id_at("d").as_deref(), Some(c.id.as_str()));
    assert_eq!(bed.cloud.0.borrow().uploads, uploads, "nothing sent again");
}

#[test]
fn a_folder_renamed_here_to_the_name_of_a_folder_new_in_icloud_keeps_both() {
    let bed = Bed::new();
    let p = bed.cloud.folder(ROOT_ID, "P");
    let x = bed.cloud.file(&p.id, "x.txt", "x", bed.time());
    bed.settle();
    fs::rename(bed.root().join("P"), bed.root().join("r")).unwrap();
    let r = bed.cloud.folder(ROOT_ID, "r");
    bed.cloud.file(&r.id, "y.txt", "y", bed.time());
    let uploads = bed.cloud.0.borrow().uploads;
    bed.settle();
    assert!(bed.cloud.0.borrow().trashed.is_empty(), "{:?}", bed.cloud.paths());
    assert_eq!(bed.cloud.0.borrow().uploads, uploads, "nothing sent again");
    assert!(bed.cloud.id_at("r/y.txt").is_some());
    let moved = bed.cloud.0.borrow().path_of(&x.id);
    assert!(moved.ends_with("/x.txt") && moved != "r/x.txt", "{moved}");
}

#[test]
fn a_file_renamed_here_to_the_name_of_a_file_new_in_icloud_keeps_both() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "a.txt", "a", bed.time());
    bed.settle();
    fs::rename(bed.root().join("a.txt"), bed.root().join("b.txt")).unwrap();
    bed.cloud.file(ROOT_ID, "b.txt", "theirs", bed.time());
    let uploads = bed.cloud.0.borrow().uploads;
    bed.settle();
    assert!(bed.cloud.0.borrow().trashed.is_empty());
    assert_eq!(bed.cloud.0.borrow().uploads, uploads, "nothing sent again");
    assert_eq!(bed.cloud.text("b.txt").as_deref(), Some("theirs"));
    assert!(bed.cloud.0.borrow().nodes[&a.id].name.contains("conflicted copy"));
}

#[test]
fn a_folder_moved_here_into_a_new_folder_of_its_old_name_moves_in_icloud_too() {
    let bed = Bed::new();
    let p = bed.cloud.folder(ROOT_ID, "P");
    let x = bed.cloud.file(&p.id, "x.txt", "x", bed.time());
    bed.settle();
    fs::create_dir(bed.root().join("Q")).unwrap();
    fs::rename(bed.root().join("P"), bed.root().join("Q/P")).unwrap();
    fs::create_dir(bed.root().join("P")).unwrap();
    fs::rename(bed.root().join("Q"), bed.root().join("P/Q")).unwrap();
    let uploads = bed.cloud.0.borrow().uploads;
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["P", "P/Q", "P/Q/P", "P/Q/P/x.txt"]);
    assert_eq!(bed.cloud.id_at("P/Q/P").as_deref(), Some(p.id.as_str()));
    assert_eq!(bed.cloud.id_at("P/Q/P/x.txt").as_deref(), Some(x.id.as_str()));
    assert!(bed.cloud.0.borrow().trashed.is_empty());
    assert_eq!(bed.cloud.0.borrow().uploads, uploads, "nothing sent again");
}

#[test]
fn a_folder_moved_here_into_a_new_folder_of_its_old_name_waits_while_icloud_refuses_and_the_rest_syncs() {
    let bed = Bed::new();
    bed.cloud.folder(ROOT_ID, "P");
    bed.settle();
    fs::create_dir(bed.root().join("Q")).unwrap();
    fs::rename(bed.root().join("P"), bed.root().join("Q/P")).unwrap();
    fs::create_dir(bed.root().join("P")).unwrap();
    fs::rename(bed.root().join("Q"), bed.root().join("P/Q")).unwrap();
    bed.write("other.txt", "unrelated");
    bed.cloud.0.borrow_mut().refuses_moves = true;
    let outcome = bed.try_sync(false).unwrap();
    assert_eq!(outcome.problems.len(), 1, "{:?}", outcome.problems);
    assert_eq!(bed.cloud.text("other.txt").as_deref(), Some("unrelated"));
    assert!(bed.cloud.0.borrow().trashed.is_empty());
    bed.cloud.0.borrow_mut().refuses_moves = false;
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["P", "P/Q", "P/Q/P", "other.txt"]);
}

#[test]
fn a_file_moved_here_over_one_removed_takes_its_name_in_icloud() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "a.txt", "a", bed.time());
    let b = bed.cloud.file(ROOT_ID, "b.txt", "b", bed.time());
    bed.settle();
    fs::remove_file(bed.root().join("b.txt")).unwrap();
    fs::rename(bed.root().join("a.txt"), bed.root().join("b.txt")).unwrap();
    let uploads = bed.cloud.0.borrow().uploads;
    bed.settle();
    assert_eq!(bed.cloud.id_at("b.txt").as_deref(), Some(a.id.as_str()));
    assert_eq!(bed.cloud.text("b.txt").as_deref(), Some("a"));
    assert_eq!(
        bed.cloud.0.borrow().trashed,
        std::slice::from_ref(&b.id),
        "only the one removed"
    );
    assert_eq!(bed.cloud.0.borrow().uploads, uploads, "nothing sent again");
}

#[test]
fn a_folder_renamed_here_by_case_while_a_file_in_it_is_renamed_in_icloud_stays_one_folder() {
    let bed = Bed::new();
    let q = bed.cloud.folder(ROOT_ID, "Q");
    let d = bed.cloud.file(&q.id, "d", "d", bed.time());
    bed.cloud.file(&q.id, "b.txt", "b", bed.time());
    bed.settle();
    bed.cloud.rename_item(&d.id, "c.md");
    fs::rename(bed.root().join("Q"), bed.root().join("q")).unwrap();
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["q", "q/b.txt", "q/c.md"]);
    assert_eq!(bed.cloud.id_at("q").as_deref(), Some(q.id.as_str()));
}

#[test]
fn a_folder_made_again_here_and_then_renamed_is_one_folder_renamed() {
    let bed = Bed::new();
    let q = bed.cloud.folder(ROOT_ID, "Q");
    bed.cloud.file(&q.id, "b.txt", "b", bed.time());
    bed.settle();
    // Removed and made again here (the file brought back into it), then renamed.
    fs::rename(bed.root().join("Q/b.txt"), bed.root().join("b.txt")).unwrap();
    fs::remove_dir(bed.root().join("Q")).unwrap();
    fs::create_dir(bed.root().join("Q")).unwrap();
    fs::rename(bed.root().join("b.txt"), bed.root().join("Q/b.txt")).unwrap();
    bed.settle();
    fs::rename(bed.root().join("Q"), bed.root().join("q")).unwrap();
    let uploads = bed.cloud.0.borrow().uploads;
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["q", "q/b.txt"]);
    assert_eq!(bed.cloud.id_at("q").as_deref(), Some(q.id.as_str()));
    assert_eq!(bed.cloud.0.borrow().uploads, uploads);
}

#[test]
fn a_new_file_where_a_half_done_move_left_another_waits_for_the_move() {
    let bed = Bed::new();
    bed.cloud.folder(ROOT_ID, "P");
    let b = bed.cloud.file(ROOT_ID, "b.txt", "b", bed.time());
    bed.settle();
    // b.txt moved here to P/a.txt; iCloud moves it, then refuses the name.
    fs::rename(bed.root().join("b.txt"), bed.root().join("P/a.txt")).unwrap();
    bed.write("P/b.txt", "a new b");
    bed.cloud.0.borrow_mut().refused_names = vec!["a.txt".into()];
    bed.try_sync(false).unwrap();
    let names: Vec<String> = bed.cloud.paths();
    assert_eq!(names, ["P", "P/b.txt"], "one P/b.txt in iCloud");
    bed.cloud.0.borrow_mut().refused_names.clear();
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["P", "P/a.txt", "P/b.txt"]);
    assert_eq!(bed.cloud.id_at("P/a.txt").as_deref(), Some(b.id.as_str()));
    assert_eq!(bed.cloud.text("P/b.txt").as_deref(), Some("a new b"));
}

#[test]
fn a_folder_whose_move_icloud_refused_and_then_moved_into_a_folder_of_its_name_moves_once() {
    let bed = Bed::new();
    let r = bed.cloud.folder(ROOT_ID, "r");
    bed.cloud.file(&r.id, "a.txt", "a", bed.time());
    let s = bed.cloud.folder(ROOT_ID, "s s");
    bed.settle();
    fs::rename(bed.root().join("r"), bed.root().join("s s/r")).unwrap();
    bed.cloud.0.borrow_mut().refuses_moves = true;
    bed.try_sync(false).unwrap();
    bed.cloud.0.borrow_mut().refuses_moves = false;
    fs::rename(bed.root().join("s s"), bed.root().join("r")).unwrap();
    let uploads = bed.cloud.0.borrow().uploads;
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["r", "r/r", "r/r/a.txt"]);
    assert_eq!(bed.cloud.id_at("r").as_deref(), Some(s.id.as_str()));
    assert_eq!(bed.cloud.id_at("r/r").as_deref(), Some(r.id.as_str()));
    assert_eq!(bed.cloud.0.borrow().uploads, uploads);
}

#[test]
fn a_folder_moved_here_over_one_removed_takes_its_name_in_icloud() {
    let bed = Bed::new();
    let r = bed.cloud.folder(ROOT_ID, "r");
    let x = bed.cloud.file(&r.id, "x.txt", "x", bed.time());
    let s = bed.cloud.folder(ROOT_ID, "s s");
    bed.cloud.file(&s.id, "y.txt", "y", bed.time());
    bed.settle();
    fs::remove_dir_all(bed.root().join("r")).unwrap();
    fs::rename(bed.root().join("s s"), bed.root().join("r")).unwrap();
    let uploads = bed.cloud.0.borrow().uploads;
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["r", "r/y.txt"]);
    assert_eq!(bed.cloud.id_at("r").as_deref(), Some(s.id.as_str()));
    assert_eq!(bed.cloud.0.borrow().trashed, [r.id.clone(), x.id.clone()]);
    assert_eq!(bed.cloud.0.borrow().uploads, uploads, "nothing sent again");
}

#[test]
fn a_file_moved_here_over_one_removed_under_another_case_edited_in_icloud_keeps_both() {
    let bed = Bed::new();
    let a = bed.cloud.file(ROOT_ID, "a.txt", "a", bed.time());
    let q = bed.cloud.folder(ROOT_ID, "Q");
    let b = bed.cloud.file(&q.id, "b.txt", "b", bed.time());
    bed.settle();
    fs::remove_file(bed.root().join("a.txt")).unwrap();
    fs::rename(bed.root().join("Q/b.txt"), bed.root().join("A.TXT")).unwrap();
    bed.cloud.edit(&a.id, "a edited there", bed.time());
    let uploads = bed.cloud.0.borrow().uploads;
    bed.settle();
    assert!(bed.cloud.0.borrow().trashed.is_empty());
    assert_eq!(bed.cloud.0.borrow().uploads, uploads, "nothing sent again");
    assert_eq!(bed.cloud.text("a.txt").as_deref(), Some("a edited there"));
    assert!(bed.cloud.0.borrow().nodes[&b.id].name.contains("conflicted copy"));
}

#[test]
fn a_folder_icloud_refused_to_make_is_not_taken_for_one_another_device_makes_later() {
    let bed = Bed::new();
    bed.settle();
    fs::create_dir(bed.root().join("P")).unwrap();
    bed.write("P/mine.txt", "mine");
    bed.cloud.0.borrow_mut().refused_names = vec!["P".into()];
    bed.try_sync(false).unwrap();
    bed.cloud.0.borrow_mut().refused_names.clear();
    // Another device makes its own P; here P is renamed.
    let theirs = bed.cloud.folder(ROOT_ID, "P");
    bed.cloud.file(&theirs.id, "theirs.txt", "theirs", bed.time());
    fs::rename(bed.root().join("P"), bed.root().join("Mine")).unwrap();
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["Mine", "Mine/mine.txt", "P", "P/theirs.txt"]);
    assert_eq!(bed.cloud.id_at("P").as_deref(), Some(theirs.id.as_str()));
}

#[test]
fn an_icloud_edit_made_right_after_a_replace_is_not_taken_for_the_file_here() {
    let bed = Bed::new();
    bed.write("a.txt", "one");
    bed.settle();
    bed.write("a.txt", "two");
    let id = bed.cloud.id_at("a.txt").unwrap();
    // Another device saves the file between the replace and the listing
    // that follows it.
    let at = bed.cloud.0.borrow().listings + 1;
    let edit = MidOp::Edit {
        id,
        text: "three".into(),
        mtime_ms: bed.time(),
    };
    bed.cloud.0.borrow_mut().mid_listing = Some((at, edit));
    bed.sync();
    assert!(bed.cloud.0.borrow().mid_fired.is_some());
    bed.settle();
    assert_eq!(bed.read("a.txt").as_deref(), Some("three"));
    assert_eq!(bed.cloud.text("a.txt").as_deref(), Some("three"));
}

#[test]
fn a_file_moved_in_icloud_while_a_sync_lists_is_not_read_as_removed() {
    let bed = Bed::new();
    bed.write("Q/c.md", "kept");
    bed.settle();
    let q = bed.cloud.id_at("Q").unwrap();
    bed.cloud.file(&q, "new.txt", "new", bed.time());
    // Out of Q, which is listed after the top, into the top, which was
    // listed already.
    let at = bed.cloud.0.borrow().listings + 1;
    let moved = MidOp::Move {
        id: bed.cloud.id_at("Q/c.md").unwrap(),
        parent: Some(ROOT_ID.into()),
        name: "m.md".into(),
    };
    bed.cloud.0.borrow_mut().mid_listing = Some((at, moved));
    bed.settle();
    assert!(bed.cloud.0.borrow().mid_fired.is_some());
    assert!(bed.trashed_here().is_empty(), "{:?}", bed.trashed_here());
    assert_eq!(bed.read("m.md").as_deref(), Some("kept"));
    assert_eq!(bed.local_paths(), ["Q", "Q/new.txt", "m.md"]);
}

#[test]
fn a_file_removed_here_and_edited_in_icloud_while_a_sync_runs_comes_back() {
    let bed = Bed::new();
    bed.write("a.txt", "one");
    bed.write("b.txt", "two");
    bed.settle();
    bed.write("a.txt", "uno");
    fs::remove_file(bed.root().join("b.txt")).unwrap();
    // Another device saves b.txt after the sync listed iCloud, before it
    // sends the removal (here, while a.txt goes up).
    let at = bed.cloud.0.borrow().listings + 1;
    let edit = MidOp::Edit {
        id: bed.cloud.id_at("b.txt").unwrap(),
        text: "edited".into(),
        mtime_ms: bed.time(),
    };
    bed.cloud.0.borrow_mut().mid_listing = Some((at, edit));
    bed.sync();
    assert!(bed.cloud.0.borrow().mid_fired.is_some());
    bed.settle();
    assert!(bed.cloud.trashed_texts().is_empty(), "{:?}", bed.cloud.trashed_texts());
    assert_eq!(bed.read("b.txt").as_deref(), Some("edited"));
}

#[test]
fn a_file_renamed_on_each_side_to_the_name_both_removed_keeps_both_and_removes_neither() {
    let bed = Bed::new();
    bed.write("a.txt", "mine");
    bed.write("c.md", "theirs");
    bed.write("d", "gone");
    bed.settle();
    fs::remove_file(bed.root().join("d")).unwrap();
    bed.cloud.remove(&bed.cloud.id_at("d").unwrap());
    fs::rename(bed.root().join("a.txt"), bed.root().join("d")).unwrap();
    bed.cloud.rename_item(&bed.cloud.id_at("c.md").unwrap(), "d");
    bed.sync();
    bed.settle();
    assert_eq!(bed.cloud.trashed_texts(), ["gone"]);
    assert!(bed.trashed_here().is_empty(), "{:?}", bed.trashed_here());
    let mut texts: Vec<String> = bed.local_tree().into_values().flatten().collect();
    texts.sort();
    assert_eq!(texts, ["mine", "theirs"]);
}

#[test]
fn a_file_renamed_here_to_the_name_of_one_moved_away_on_both_sides_leaves_one_copy_of_each() {
    let bed = Bed::new();
    bed.write("a.txt", "first");
    bed.write("c.md", "second");
    bed.settle();
    let away = bed.cloud.folder(ROOT_ID, "There");
    move_there(&bed, &bed.cloud.id_at("c.md").unwrap(), &away.id);
    fs::create_dir(bed.root().join("Here")).unwrap();
    fs::rename(bed.root().join("c.md"), bed.root().join("Here/c.md")).unwrap();
    fs::rename(bed.root().join("a.txt"), bed.root().join("c.md")).unwrap();
    bed.sync();
    bed.settle();
    let mut texts: Vec<String> = bed.local_tree().into_values().flatten().collect();
    texts.sort();
    assert_eq!(texts, ["first", "second"]);
    assert_eq!(bed.local_paths(), ["Here", "There", "There/c.md", "c.md"]);
}

#[test]
fn a_folder_removed_here_whose_file_icloud_edits_while_a_sync_runs_comes_back() {
    let bed = Bed::new();
    bed.write("F/f.txt", "aaa");
    bed.settle();
    fs::remove_dir_all(bed.root().join("F")).unwrap();
    // Same size: the folder's etag does not change for it.
    let at = bed.cloud.0.borrow().listings + 1;
    let edit = MidOp::Edit {
        id: bed.cloud.id_at("F/f.txt").unwrap(),
        text: "bbb".into(),
        mtime_ms: bed.time(),
    };
    bed.cloud.0.borrow_mut().mid_listing = Some((at, edit));
    bed.try_sync(true).unwrap();
    assert!(bed.cloud.0.borrow().mid_fired.is_some());
    bed.settle();
    assert!(bed.cloud.trashed_texts().is_empty(), "{:?}", bed.cloud.trashed_texts());
    assert_eq!(bed.read("F/f.txt").as_deref(), Some("bbb"));
}

#[test]
fn a_file_moved_here_into_a_folder_holding_its_old_name_is_renamed_first() {
    let bed = Bed::new();
    bed.write("d", "mine");
    bed.write("P/d", "other");
    bed.settle();
    fs::rename(bed.root().join("d"), bed.root().join("P/e")).unwrap();
    // Stopped after the first request, the next sync finishes the move.
    let stopped = common::crash_at(&bed, false, || icloud_drive::crash::arm_named("remote.rename"));
    assert_eq!(stopped, Some("remote.rename"));
    assert_eq!(bed.cloud.paths(), ["P", "P/d", "e"]);
    bed.settle();
    assert_eq!(bed.cloud.paths(), ["P", "P/d", "P/e"]);
    assert_eq!(bed.cloud.text("P/e").as_deref(), Some("mine"));
    assert_eq!(bed.local_paths(), ["P", "P/d", "P/e"]);
}

#[test]
fn a_replace_icloud_takes_for_an_item_in_recently_deleted_leaves_nothing_in_step() {
    let bed = Bed::new();
    bed.write("a.txt", "one");
    bed.write("b.txt", "two");
    bed.settle();
    bed.cloud.0.borrow_mut().replaces_trashed = true;
    fs::remove_file(bed.root().join("a.txt")).unwrap();
    bed.write("b.txt", "edited");
    // Removed in iCloud after the sync listed it, before its replace (in
    // the pre-trash listing for a.txt).
    let at = bed.cloud.0.borrow().listings + 1;
    let gone = MidOp::Remove {
        id: bed.cloud.id_at("b.txt").unwrap(),
    };
    bed.cloud.0.borrow_mut().mid_listing = Some((at, gone));
    let outcome = bed.try_sync(false).unwrap();
    assert_eq!(bed.cloud.0.borrow().replaced_in_trash.len(), 1, "{outcome:?}");
    bed.settle();
    assert_eq!(bed.read("b.txt").as_deref(), Some("edited"));
    assert_eq!(bed.cloud.text("b.txt").as_deref(), Some("edited"));
    assert!(bed.trashed_here().is_empty(), "{:?}", bed.trashed_here());
}

#[test]
fn a_folder_icloud_lists_short_twice_is_left_alone_and_the_rest_syncs() {
    let bed = Bed::new();
    for name in ["1", "2", "3", "4"] {
        bed.write(&format!("Big/{name}.txt"), name);
    }
    bed.write("Big/Inner/x.txt", "x");
    bed.write("other.txt", "o");
    bed.settle();
    bed.cloud.0.borrow_mut().cap_listing = Some(3);
    // Removed on both sides, and a new file in it on each.
    fs::remove_file(bed.root().join("Big/1.txt")).unwrap();
    bed.cloud.remove(&bed.cloud.id_at("Big/2.txt").unwrap());
    bed.write("Big/mine.txt", "mine");
    let big = bed.cloud.id_at("Big").unwrap();
    bed.cloud.file(&big, "theirs.txt", "theirs", bed.time());
    bed.write("new.txt", "new");
    // The first short listing stops the sync, as any cut-short answer.
    assert!(matches!(
        bed.try_sync(true),
        Err(Error::Remote(remote::Error::Partial { .. }))
    ));
    // The next one syncs everything else, and nothing in Big.
    bed.sync();
    bed.sync();
    assert!(bed.trashed_here().is_empty(), "{:?}", bed.trashed_here());
    assert!(
        bed.cloud.trashed_texts().iter().all(|t| t == "2"),
        "{:?}",
        bed.cloud.trashed_texts()
    );
    assert_eq!(bed.cloud.text("new.txt").as_deref(), Some("new"));
    assert!(bed.read("Big/2.txt").is_some() && bed.read("Big/theirs.txt").is_none());
    assert!(bed.cloud.text("Big/1.txt").is_some() && bed.cloud.text("Big/mine.txt").is_none());
    assert!(bed.not_synced().contains(&"Big".to_string()), "{:?}", bed.not_synced());
    // Listed in full again, it syncs as ever.
    bed.cloud.0.borrow_mut().cap_listing = None;
    bed.settle();
    assert!(!bed.not_synced().contains(&"Big".to_string()));
    assert_eq!(bed.read("Big/theirs.txt").as_deref(), Some("theirs"));
    assert_eq!(bed.cloud.text("Big/mine.txt").as_deref(), Some("mine"));
}

#[test]
fn an_upload_answered_without_saying_what_it_made_is_found_not_sent_again() {
    let bed = Bed::new();
    bed.write("a.txt", "one");
    bed.settle();
    bed.write("new.txt", "new");
    bed.cloud.0.borrow_mut().upload_unanswered_once = true;
    let outcome = bed.try_sync(false).unwrap();
    assert_eq!(outcome.problems.len(), 1, "{outcome:?}");
    // Renamed here before the next sync: still found, by its size and date.
    fs::rename(bed.root().join("new.txt"), bed.root().join("renamed.txt")).unwrap();
    bed.settle();
    assert_eq!(bed.cloud.0.borrow().uploads, 2);
    assert_eq!(bed.cloud.paths(), ["a.txt", "renamed.txt"]);
}

#[test]
fn a_folder_renamed_here_to_the_name_one_takes_in_icloud_while_it_goes_into_that_one_moves_nothing_else() {
    let bed = Bed::new();
    bed.write("Q/x.txt", "in Q");
    bed.write("s s/y.txt", "in s s");
    bed.settle();
    // In iCloud Q is renamed r and s s goes into it; here s s is renamed r.
    let q = bed.cloud.id_at("Q").unwrap();
    bed.cloud.rename_item(&q, "r");
    move_there(&bed, &bed.cloud.id_at("s s").unwrap(), &q);
    fs::rename(bed.root().join("s s"), bed.root().join("r")).unwrap();
    bed.sync();
    bed.settle();
    assert!(
        bed.cloud.0.borrow().trashed.is_empty(),
        "{:?}",
        bed.cloud.trashed_texts()
    );
    assert!(bed.trashed_here().is_empty(), "{:?}", bed.trashed_here());
    assert_eq!(bed.cloud.paths(), ["r", "r/s s", "r/s s/y.txt", "r/x.txt"]);
}

#[test]
fn a_file_moved_here_into_a_new_folder_named_as_a_file_in_icloud_is_kept_once() {
    let bed = Bed::new();
    bed.write("a.txt", "mine");
    bed.settle();
    bed.cloud.file(ROOT_ID, "T", "theirs", bed.time());
    fs::create_dir(bed.root().join("T")).unwrap();
    fs::rename(bed.root().join("a.txt"), bed.root().join("T/a.txt")).unwrap();
    for _ in 0..3 {
        bed.sync();
    }
    bed.settle();
    assert!(
        bed.cloud.0.borrow().trashed.is_empty(),
        "{:?}",
        bed.cloud.trashed_texts()
    );
    let mut texts: Vec<String> = bed.local_tree().into_values().flatten().collect();
    texts.sort();
    assert_eq!(texts, ["mine", "theirs"]);
}

/// What iCloud holds and this computer does not yet, as the background sync
/// being off leaves it: a sync brought `a.txt`, then other devices added the
/// rest, and a file made here was never sent.
fn only_in_icloud(bed: &Bed) {
    bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    bed.cloud.file(&docs.id, "Taxes.pdf", "taxes", 1_700_000_000_000);
    bed.cloud.file(&docs.id, "Other.pdf", "other", bed.time());
    bed.cloud.file(ROOT_ID, "b.txt", "two", bed.time());
    bed.write("mine.txt", "not sent yet");
}

#[test]
fn one_file_is_fetched_as_a_sync_would_bring_it_and_nothing_else_is_done() {
    let bed = Bed::new();
    only_in_icloud(&bed);
    let uploads = bed.cloud.0.borrow().uploads;
    assert_eq!(bed.fetch_one("Docs/Taxes.pdf").unwrap(), Fetched::Placed);
    // The file, dated as in iCloud, in a folder made for it; no temp file left, nothing else brought or sent.
    assert_eq!(bed.read("Docs/Taxes.pdf").as_deref(), Some("taxes"));
    let entry = local::stat(&bed.root().join("Docs/Taxes.pdf")).unwrap().unwrap();
    assert_eq!(entry.mtime_ns, 1_700_000_000_000 * 1_000_000);
    let here: Vec<String> = bed.local_tree().into_keys().collect();
    assert_eq!(here, ["Docs", "Docs/Taxes.pdf", "a.txt", "mine.txt"]);
    assert_eq!(bed.cloud.0.borrow().downloads, 2, "a.txt by the sync, and this one");
    assert_eq!(bed.cloud.0.borrow().uploads, uploads);
    assert_eq!(*bed.started.borrow().last().unwrap(), "download Docs/Taxes.pdf");
    // The sync that follows finds it as one it brought itself: it brings and sends the rest, and that file not again.
    let outcome = bed.sync();
    assert!(
        !outcome.done.iter().any(|line| line.contains("Taxes")),
        "{:?}",
        outcome.done
    );
    assert!(
        !outcome.done.iter().any(|line| line.contains("conflict")),
        "{:?}",
        outcome.done
    );
    bed.settle();
    assert_eq!(bed.cloud.0.borrow().downloads, 4, "Other.pdf and b.txt");
    assert_eq!(
        bed.cloud.paths(),
        ["Docs", "Docs/Other.pdf", "Docs/Taxes.pdf", "a.txt", "b.txt", "mine.txt"]
    );
    assert!(bed.trashed_here().is_empty() && bed.cloud.trashed_texts().is_empty());
}

#[test]
fn a_file_changed_in_icloud_since_the_last_listing_is_fetched_as_it_is_now() {
    let bed = Bed::new();
    bed.cloud.file(ROOT_ID, "a.txt", "one", bed.time());
    bed.settle();
    let taxes = bed.cloud.file(ROOT_ID, "Taxes.pdf", "as first listed", bed.time());
    // The last listing knows it as it was (a dry run lists and brings nothing).
    bed.run(true, false).unwrap();
    bed.cloud.edit(&taxes.id, "as it is now, and longer", 1_710_000_000_000);
    assert_eq!(bed.fetch_one("Taxes.pdf").unwrap(), Fetched::Placed);
    assert_eq!(bed.read("Taxes.pdf").as_deref(), Some("as it is now, and longer"));
    let entry = local::stat(&bed.root().join("Taxes.pdf")).unwrap().unwrap();
    assert_eq!(entry.mtime_ns, 1_710_000_000_000 * 1_000_000);
    let again = bed.settle();
    assert!(again.done.is_empty(), "{:?}", again.done);
    // One that went from iCloud since is gone, and nothing is made here.
    let old = bed.cloud.file(ROOT_ID, "Old.pdf", "old", bed.time());
    bed.run(true, false).unwrap();
    bed.cloud.remove(&old.id);
    assert_eq!(bed.fetch_one("Old.pdf").unwrap(), Fetched::Gone);
    assert_eq!(bed.fetch_one("Never/Was.pdf").unwrap(), Fetched::Gone);
    assert!(!bed.root().join("Never").exists());
}

#[test]
fn what_a_sync_leaves_in_icloud_is_not_fetched() {
    let bed = Bed::new();
    only_in_icloud(&bed);
    let downloads = bed.cloud.0.borrow().downloads;
    let left = |path: &str| match bed.fetch_one(path).unwrap() {
        Fetched::Left(why) => why,
        other => panic!("{path}: {other:?}"),
    };
    // A package: set aside, with the reason `status` gives, and not asked for twice.
    let doc = bed.cloud.file(ROOT_ID, "letter.pages", "bundle", bed.time());
    bed.cloud.0.borrow_mut().packages.push(doc.id.clone());
    assert!(left("letter.pages").contains("a package"));
    assert!(left("letter.pages").contains("a package"));
    assert!(!bed.root().join("letter.pages").exists());
    // A folder is a sync's to bring.
    assert!(left("Docs").contains("a folder"));
    assert!(!bed.root().join("Docs").exists());
    // Nothing is written through a link, or below a file.
    let outside = bed.dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, bed.root().join("Docs")).unwrap();
    assert!(left("Docs/Taxes.pdf").contains("no folder of iCloud Drive's here"));
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    fs::remove_file(bed.root().join("Docs")).unwrap();
    fs::write(bed.root().join("Docs"), "a file in the way").unwrap();
    assert!(left("Docs/Taxes.pdf").contains("no folder of iCloud Drive's here"));
    // Nor over a file put there meanwhile, which a sync looks at first.
    fs::write(bed.root().join("b.txt"), "mine").unwrap();
    assert!(left("b.txt").contains("something else is at that name"));
    assert_eq!(bed.read("b.txt").as_deref(), Some("mine"));
    assert_eq!(bed.cloud.0.borrow().downloads, downloads);
    assert!(!bed.local_tree().keys().any(|name| name.contains(".part")));
}

#[test]
fn signed_out_nothing_is_fetched() {
    let bed = Bed::new();
    only_in_icloud(&bed);
    let before = bed.local_tree();
    bed.cloud.0.borrow_mut().signed_out = true;
    let failed = bed.fetch_one("Docs/Taxes.pdf").unwrap_err();
    assert!(
        matches!(
            failed,
            Error::Remote(remote::Error::Session(icloud_session::Error::SignInRequired))
        ),
        "{failed:?}"
    );
    assert_eq!(bed.local_tree(), before);
    // And with the folder gone (a disk not mounted) nothing is made in its place.
    bed.cloud.0.borrow_mut().signed_out = false;
    fs::rename(bed.root(), bed.dir.path().join("away")).unwrap();
    assert!(matches!(bed.fetch_one("Docs/Taxes.pdf"), Err(Error::FolderMissing(_))));
    assert!(!bed.root().exists());
}

#[test]
fn folder_listings_are_batched_per_level() {
    let bed = Bed::new();
    for i in 0..10 {
        let dir = bed.cloud.folder(ROOT_ID, &format!("Folder{i:02}"));
        bed.cloud.file(&dir.id, "f.txt", &format!("v{i}"), bed.time());
    }
    bed.sync();
    // 1 batch for ROOT_ID + 1 batch for all 10 sibling folders = 2 batched list_many calls.
    assert_eq!(bed.cloud.0.borrow().list_calls, 2);
    assert_eq!(bed.cloud.0.borrow().listings, 11);
}

#[test]
fn uploads_and_downloads_run_in_parallel_and_coalesce_parent_relistings() {
    let bed = Bed::new();
    bed.cloud.0.borrow_mut().workers = 4;
    bed.cloud.0.borrow_mut().transfer_delay_ms = 25;

    // Upload 8 files into 2 new nested folders (4 per folder).
    for dir in ["Alpha", "Beta"] {
        for i in 0..4 {
            bed.write(&format!("{dir}/sub/f{i}.txt"), &format!("{dir}-{i}"));
        }
    }
    bed.sync();
    // Peak upload concurrency must exceed 1 when workers = 4.
    assert!(
        bed.cloud.peak_transfers() >= 2,
        "expected parallel uploads, peak={}",
        bed.cloud.peak_transfers()
    );
    // Parent folder creation: 1 batched call for [Alpha, Beta] at depth 0, then 2 single calls for sub.
    assert_eq!(bed.cloud.0.borrow().create_folder_calls, 1);
    // 8 uploaded files across 2 parent folders should coalesce into 1 batched parent re-listing (2 folders listed),
    // NOT 8 sequential parent listings.
    // Total list_calls during first sync: 1 (crawl root) + 1 (coalesced post-upload re-list of Alpha/sub & Beta/sub) = 2.
    assert_eq!(bed.cloud.0.borrow().list_calls, 2);
    assert_eq!(
        bed.cloud.0.borrow().listings,
        3,
        "root + 2 coalesced parent re-listings"
    );

    // Settle feed token from the first sync, then edit 6 files locally and verify Replace
    // also coalesces parent re-listings to 1x per parent.
    bed.settle();
    let before_calls = bed.cloud.0.borrow().list_calls;
    let before_listings = bed.cloud.0.borrow().listings;
    bed.cloud.reset_peak_transfers();
    for dir in ["Alpha", "Beta"] {
        for i in 0..3 {
            bed.write(&format!("{dir}/sub/f{i}.txt"), &format!("{dir}-{i}-v2"));
        }
    }
    bed.sync();
    assert!(bed.cloud.peak_transfers() >= 2, "expected parallel replaces");
    // Crawl lists root (1 call, unchanged etags reused), then 1 coalesced post-replace re-list of 2 parents.
    assert_eq!(bed.cloud.0.borrow().list_calls - before_calls, 2);
    assert_eq!(bed.cloud.0.borrow().listings - before_listings, 3);

    // Now add 8 remote files and verify parallel download.
    let alpha_sub = bed.cloud.id_at("Alpha/sub").unwrap();
    for i in 0..8 {
        bed.cloud
            .file(&alpha_sub, &format!("remote{i}.txt"), &format!("r{i}"), bed.time());
    }
    bed.cloud.reset_peak_transfers();
    bed.settle();
    assert!(
        bed.cloud.peak_transfers() >= 2,
        "expected parallel downloads, peak={}",
        bed.cloud.peak_transfers()
    );
    for i in 0..8 {
        assert_eq!(
            bed.read(&format!("Alpha/sub/remote{i}.txt")).as_deref(),
            Some(format!("r{i}").as_str())
        );
    }
}

#[test]
fn remote_trash_and_moves_are_batched() {
    let bed = Bed::new();
    let docs = bed.cloud.folder(ROOT_ID, "Docs");
    let dest = bed.cloud.folder(ROOT_ID, "Dest");
    for i in 0..5 {
        bed.cloud
            .file(&docs.id, &format!("d{i}.txt"), &format!("d{i}"), bed.time());
    }
    for i in 0..3 {
        bed.cloud
            .file(ROOT_ID, &format!("m{i}.txt"), &format!("m{i}"), bed.time());
    }
    bed.settle();

    // Move 3 files into Dest in one round -> 1 batched move_many call.
    let before_moves = bed.cloud.0.borrow().move_calls;
    for i in 0..3 {
        fs::rename(
            bed.root().join(format!("m{i}.txt")),
            bed.root().join(format!("Dest/m{i}.txt")),
        )
        .unwrap();
    }
    bed.settle();
    assert_eq!(bed.cloud.0.borrow().move_calls - before_moves, 1);
    for i in 0..3 {
        let id = bed.cloud.id_at(&format!("Dest/m{i}.txt")).unwrap();
        assert_eq!(bed.cloud.0.borrow().nodes[&id].parent, dest.id);
    }

    // Delete 5 files locally -> 1 coalesced parent listing + 1 batched trash_many call.
    let before_trash = bed.cloud.0.borrow().trash_calls;
    let before_listings = bed.cloud.0.borrow().listings;
    for i in 0..5 {
        fs::remove_file(bed.root().join(format!("Docs/d{i}.txt"))).unwrap();
    }
    bed.sync();
    assert_eq!(bed.cloud.0.borrow().trash_calls - before_trash, 1);
    // 1 listing for root during crawl + 1 coalesced parent listing for Docs before trash = 2.
    assert_eq!(bed.cloud.0.borrow().listings - before_listings, 2);
}

/// A moved item can be in neither folder's listing. Only the feed tells, so a listing it cannot confirm removes nothing.
#[test]
fn a_listing_the_feed_cannot_confirm_removes_nothing() {
    for never_quiet in [false, true] {
        let bed = Bed::new();
        bed.write("Q/c.md", "kept");
        bed.settle();
        let q = bed.cloud.id_at("Q").unwrap();
        bed.cloud.file(&q, "new.txt", "new", bed.time());
        let at = bed.cloud.0.borrow().listings + 1;
        let moved = MidOp::Move {
            id: bed.cloud.id_at("Q/c.md").unwrap(),
            parent: Some(ROOT_ID.into()),
            name: "m.md".into(),
        };
        bed.cloud.0.borrow_mut().mid_listing = Some((at, moved));
        if never_quiet {
            bed.cloud.0.borrow_mut().never_quiet = true;
        } else {
            bed.cloud.0.borrow_mut().feed_fails_in = Some(1);
        }
        let result = bed.try_sync(false);
        assert!(result.is_err(), "{result:?}");
        assert!(bed.cloud.0.borrow().mid_fired.is_some());
        assert!(bed.trashed_here().is_empty(), "{:?}", bed.trashed_here());
        assert_eq!(bed.read("Q/c.md").as_deref(), Some("kept"));
        bed.cloud.0.borrow_mut().never_quiet = false;
        bed.settle();
        assert_eq!(bed.read("m.md").as_deref(), Some("kept"));
    }
}
