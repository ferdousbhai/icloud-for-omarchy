use crate::support;

use std::collections::HashSet;
use std::path::Path;

use icloud_photos::catalog::{Catalog, Find, PathKind, SYNC_TOKEN_KEY, Shown};
use icloud_photos::cloudkit::{Asset, AssetPart, Details, Kind, MasterInfo, Resource, SUBTYPE_SCREENSHOT};

fn asset(id: &str, created: i64) -> Asset {
    let res = |k: &str| {
        Some(Resource {
            url: format!("https://example.invalid/{k}/{id}"),
            size: 1,
            file_type: None,
        })
    };
    Asset {
        id: id.into(),
        change_tag: None,
        created,
        deleted: false,
        details: Default::default(),
        master: MasterInfo {
            master_id: format!("M-{id}"),
            filename: format!("{id}.JPG"),
            size: 1,
            width: 1,
            height: 1,
            kind: Kind::Photo,
            original: res("orig"),
            thumb: res("thumb"),
            medium: res("med"),
            live: None,
        },
    }
}

#[test]
fn path_lookups_use_the_partial_indexes() {
    let cat = Catalog::open_in_memory().unwrap();
    for (sql, index) in [
        (
            "SELECT EXISTS(SELECT 1 FROM assets WHERE local_path = ?1 AND id != ?2)
                 OR EXISTS(SELECT 1 FROM assets WHERE live_path = ?1 AND id != ?2)",
            "assets_by_local_path",
        ),
        (
            "SELECT EXISTS(SELECT 1 FROM assets WHERE local_path = ?1 AND id != ?2)
                 OR EXISTS(SELECT 1 FROM assets WHERE live_path = ?1 AND id != ?2)",
            "assets_by_live_path",
        ),
        (
            "UPDATE assets SET medium_path = NULL WHERE medium_path = ?1",
            "assets_by_medium_path",
        ),
    ] {
        let plan = cat.explain(sql).unwrap();
        assert!(plan.contains(index), "{index} not in plan:\n{plan}");
        assert!(!plan.contains("SCAN assets"), "full scan:\n{plan}");
    }
}

#[test]
fn an_old_catalog_gains_the_path_indexes_and_keeps_its_rows() {
    let tmp = support::temp_dir("migrate");
    let path = tmp.path().join("catalog.db");
    {
        // A catalog as the previous release left it: tables, no indexes on paths.
        let cat = Catalog::open(&path).unwrap();
        cat.upsert_asset(&asset("A", 10)).unwrap();
        cat.set_path("A", PathKind::Original, Some(Path::new("/lib/A.JPG")))
            .unwrap();
        drop(cat);
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "DROP INDEX assets_by_local_path; DROP INDEX assets_by_live_path;
             DROP INDEX assets_by_medium_path; ALTER TABLE assets DROP COLUMN live_size;",
        )
        .unwrap();
    }
    let cat = Catalog::open(&path).unwrap();
    // The video's size, a later column, is not known (0) until a sync brings it.
    assert_eq!(cat.asset("A").unwrap().unwrap().live_size, 0);
    assert!(cat.path_taken(Path::new("/lib/A.JPG"), "B").unwrap());
    assert!(!cat.path_taken(Path::new("/lib/A.JPG"), "A").unwrap());
    drop(cat);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let indexes: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name LIKE 'assets_by_%_path'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(indexes, 3);
}

#[test]
fn live_paths_count_as_taken_and_forget_medium_matches_exactly() {
    let cat = Catalog::open_in_memory().unwrap();
    cat.upsert_asset(&asset("A", 10)).unwrap();
    cat.upsert_asset(&asset("B", 20)).unwrap();
    cat.set_path("A", PathKind::Live, Some(Path::new("/lib/A.MOV")))
        .unwrap();
    cat.set_path("B", PathKind::Medium, Some(Path::new("/cache/medium/B.jpg")))
        .unwrap();
    assert!(cat.path_taken(Path::new("/lib/A.MOV"), "B").unwrap());
    assert!(!cat.path_taken(Path::new("/lib/B.MOV"), "B").unwrap());
    cat.forget_medium(Path::new("/cache/medium/A.jpg")).unwrap();
    assert!(cat.asset("B").unwrap().unwrap().medium_path.is_some());
    cat.forget_medium(Path::new("/cache/medium/B.jpg")).unwrap();
    assert!(cat.asset("B").unwrap().unwrap().medium_path.is_none());
}

#[test]
fn move_paths_moves_what_is_under_the_folder_only() {
    let cat = Catalog::open_in_memory().unwrap();
    for (id, path) in [
        ("A", "/P/icloud-photos/2025/09/A.JPG"),
        ("B", "/P/icloud-photos-old/2025/09/B.JPG"),
        ("C", "/P/icloud-photos/2024/C.JPG"),
    ] {
        cat.upsert_asset(&asset(id, 10)).unwrap();
        cat.set_path(id, PathKind::Original, Some(Path::new(path))).unwrap();
    }
    cat.set_path("A", PathKind::Live, Some(Path::new("/P/icloud-photos/2025/09/A.MOV")))
        .unwrap();
    let moved = cat
        .move_paths(Path::new("/P/icloud-photos/2025"), Path::new("/P/2025"))
        .unwrap();
    assert_eq!(moved, 2);
    let a = cat.asset("A").unwrap().unwrap();
    assert_eq!(a.local_path.as_deref(), Some(Path::new("/P/2025/09/A.JPG")));
    assert_eq!(a.live_path.as_deref(), Some(Path::new("/P/2025/09/A.MOV")));
    let path = |id: &str| cat.asset(id).unwrap().unwrap().local_path;
    assert_eq!(
        path("B").as_deref(),
        Some(Path::new("/P/icloud-photos-old/2025/09/B.JPG"))
    );
    assert_eq!(path("C").as_deref(), Some(Path::new("/P/icloud-photos/2024/C.JPG")));
}

#[test]
fn mark_missing_deleted_marks_exactly_the_unseen() {
    let mut cat = Catalog::open_in_memory().unwrap();
    // More than one batch of ids.
    let n = 1_234;
    for i in 0..n {
        cat.upsert_asset(&asset(&format!("A{i:05}"), i)).unwrap();
    }
    let seen: HashSet<String> = (0..n).filter(|i| i % 3 != 0).map(|i| format!("A{i:05}")).collect();
    let marked = cat.transaction(|cat| cat.mark_missing_deleted(&seen)).unwrap();
    assert_eq!(marked, (0..n).filter(|i| i % 3 == 0).count());
    assert_eq!(cat.count().unwrap() as usize, seen.len());
    assert!(cat.asset("A00000").unwrap().unwrap().deleted);
    assert!(!cat.asset("A00001").unwrap().unwrap().deleted);
    // Nothing new to mark the second time.
    assert_eq!(cat.mark_missing_deleted(&seen).unwrap(), 0);
}

#[test]
fn grid_rows_match_the_full_rows() {
    let cat = Catalog::open_in_memory().unwrap();
    cat.upsert_asset(&asset("A", 10)).unwrap();
    cat.upsert_asset(&asset("B", 20)).unwrap();
    cat.set_path("A", PathKind::Thumb, Some(Path::new("/cache/thumbs/A.jpg")))
        .unwrap();
    let full = cat.assets(None).unwrap();
    let slim = cat.grid_assets(None).unwrap();
    assert_eq!(slim.len(), full.len());
    for (s, f) in slim.iter().zip(&full) {
        assert_eq!(
            (&s.id, s.created, &s.thumb_path, s.kind, s.is_live, &s.filename),
            (&f.id, f.created, &f.thumb_path, f.kind, f.is_live, &f.filename)
        );
    }
    assert_eq!(slim[0].id, "B", "newest first");
}

#[test]
fn a_restore_is_remembered_for_a_rerun_then_forgotten_once_the_item_is_back() {
    let cat = Catalog::open_in_memory().unwrap();
    for id in ["A", "B"] {
        cat.upsert_asset(&asset(id, 1)).unwrap();
        cat.mark_deleted(id, None).unwrap();
        cat.mark_restored(id, None).unwrap();
    }
    let now = icloud_session::time::now_secs() as i64;
    // B was deleted again on another device (a sync marks it so).
    cat.upsert_asset(&Asset {
        deleted: true,
        ..asset("B", 1)
    })
    .unwrap();
    // A sync now keeps what a restore just wrote: a rerun still finds it done.
    let day = icloud_photos::sync::RESTORE_REMEMBERED;
    assert_eq!(cat.forget_restored(now - day).unwrap(), 0);
    assert!(cat.was_restored("A").unwrap());
    // A day later the one back in the library is forgotten; the other is kept.
    assert_eq!(cat.forget_restored(now + day).unwrap(), 1);
    assert!(!cat.was_restored("A").unwrap());
    assert!(cat.was_restored("B").unwrap());
}

fn details() -> Details {
    Details {
        favorite: true,
        subtype: SUBTYPE_SCREENSHOT,
        duration_ms: 0,
        title: Some("Receipt".into()),
        caption: Some("The ferry tickets".into()),
        keywords: vec!["travel".into(), "to keep".into()],
        place: Some((38.7223, -9.1393)),
    }
}

/// A catalog made before the columns a search goes by gains them, keeps its
/// rows and paths, and is marked: an incremental sync would never bring
/// what the items already here say of themselves.
#[test]
fn an_old_catalog_gains_the_search_columns_and_waits_for_a_full_sync() {
    let tmp = support::temp_dir("migrate-details");
    let path = tmp.path().join("catalog.db");
    {
        let cat = Catalog::open(&path).unwrap();
        cat.upsert_asset(&asset("A", 10)).unwrap();
        cat.set_path("A", PathKind::Original, Some(Path::new("/lib/A.JPG")))
            .unwrap();
        cat.set_meta(SYNC_TOKEN_KEY, Some("tok-1")).unwrap();
        drop(cat);
        let conn = rusqlite::Connection::open(&path).unwrap();
        for column in [
            "favorite",
            "subtype",
            "duration_ms",
            "title",
            "caption",
            "keywords",
            "lat",
            "lon",
        ] {
            conn.execute(&format!("ALTER TABLE assets DROP COLUMN {column}"), [])
                .unwrap();
        }
    }
    let cat = Catalog::open(&path).unwrap();
    let row = cat.asset("A").unwrap().unwrap();
    assert_eq!(row.details, Details::default(), "not known until a sync brings it");
    assert_eq!(row.local_path.as_deref(), Some(Path::new("/lib/A.JPG")));
    assert!(
        cat.details_pending().unwrap(),
        "the next sync lists everything, and until it has a search is told so"
    );

    // Opened again it still waits, whatever token a sync by an earlier release left meanwhile.
    cat.set_meta(SYNC_TOKEN_KEY, Some("tok-2")).unwrap();
    drop(cat);
    let cat = Catalog::open(&path).unwrap();
    assert!(cat.details_pending().unwrap());
    cat.details_listed().unwrap();
    assert!(!cat.details_pending().unwrap());
    // A new catalog waits for nothing.
    assert!(!Catalog::open_in_memory().unwrap().details_pending().unwrap());
}

/// What an asset says of itself is kept as it came and comes back the same,
/// from a whole asset and from an asset's record alone; a master's change
/// leaves it.
#[test]
fn details_are_kept_and_follow_the_asset_not_the_master() {
    let cat = Catalog::open_in_memory().unwrap();
    let mut a = asset("A", 10);
    a.details = details();
    cat.upsert_asset(&a).unwrap();
    cat.upsert_asset(&asset("B", 20)).unwrap();
    let row = cat.asset("A").unwrap().unwrap();
    assert_eq!(row.details, details());
    assert_eq!(row.shown(), Shown::Screenshot);
    assert_eq!(cat.asset("B").unwrap().unwrap().details, Details::default());

    cat.update_master(&a.master).unwrap();
    assert_eq!(cat.asset("A").unwrap().unwrap().details, details());

    let part = |id: &str, details: Details| AssetPart {
        id: id.into(),
        master_id: format!("M-{id}"),
        change_tag: None,
        created: 10,
        deleted: false,
        details,
    };
    assert!(cat.update_asset_part(&part("B", details())).unwrap());
    assert_eq!(cat.asset("B").unwrap().unwrap().details, details());
    // Unfavourited, the caption and the place taken away: gone here too.
    assert!(cat.update_asset_part(&part("A", Details::default())).unwrap());
    let row = cat.asset("A").unwrap().unwrap();
    assert_eq!((row.details.clone(), row.shown()), (Details::default(), Shown::Photo));
}

/// `search` narrows in the query by album, dates, kind, favourite and
/// having a place, newest first, and stops at the limit among those the
/// caller keeps; deleted items are never found.
#[test]
fn search_narrows_newest_first_and_stops_at_the_limit() {
    let cat = Catalog::open_in_memory().unwrap();
    for i in 0..10i64 {
        let mut a = asset(&format!("A{i}"), 100 + i);
        a.details.favorite = i % 2 == 0;
        a.details.place = (i % 3 == 0).then_some((1.0, 2.0));
        a.details.subtype = if i == 4 { SUBTYPE_SCREENSHOT } else { 0 };
        if i == 5 {
            a.master.kind = Kind::Video;
        }
        if i == 6 {
            a.master.live = a.master.original.clone();
        }
        cat.upsert_asset(&a).unwrap();
    }
    cat.mark_deleted("A8", None).unwrap();
    let ids = |find: Find, limit: usize| -> Vec<String> {
        cat.search(&find, |_| true, limit)
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect()
    };
    let all = ids(Find::default(), usize::MAX);
    assert_eq!(all, ["A9", "A7", "A6", "A5", "A4", "A3", "A2", "A1", "A0"]);
    assert_eq!(
        all,
        cat.assets(None).unwrap().into_iter().map(|r| r.id).collect::<Vec<_>>()
    );
    let find = |change: fn(&mut Find)| {
        let mut find = Find::default();
        change(&mut find);
        find
    };
    assert_eq!(ids(find(|f| f.favorite = true), usize::MAX), ["A6", "A4", "A2", "A0"]);
    assert_eq!(ids(find(|f| f.placed = true), usize::MAX), ["A9", "A6", "A3", "A0"]);
    assert_eq!(ids(find(|f| f.since = Some(107)), usize::MAX), ["A9", "A7"]);
    assert_eq!(ids(find(|f| f.before = Some(102)), usize::MAX), ["A1", "A0"]);
    assert_eq!(ids(find(|f| f.kind = Some(Shown::Screenshot)), usize::MAX), ["A4"]);
    assert_eq!(ids(find(|f| f.kind = Some(Shown::Video)), usize::MAX), ["A5"]);
    assert_eq!(ids(find(|f| f.kind = Some(Shown::Live)), usize::MAX), ["A6"]);
    assert_eq!(ids(find(|f| f.kind = Some(Shown::Photo)), usize::MAX).len(), 6);
    // Each kind's query sorts as a row sorts itself.
    for kind in [Shown::Photo, Shown::Video, Shown::Live, Shown::Screenshot] {
        let found = cat.search(&find_kind(kind), |_| true, usize::MAX).unwrap();
        assert!(found.iter().all(|r| r.shown() == kind), "{kind:?}");
    }
    // The limit counts what was kept, and nothing is read past it.
    let mut read = 0;
    let odd = cat
        .search(
            &Find::default(),
            |r| {
                read += 1;
                r.created % 2 == 1
            },
            2,
        )
        .unwrap();
    assert_eq!(odd.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["A9", "A7"]);
    assert_eq!(read, 2);
    assert!(cat.search(&Find::default(), |_| true, 0).unwrap().is_empty());
    // By date, the index on (deleted, created) answers: no sort of the whole table.
    let plan = cat
        .explain("SELECT id FROM assets WHERE deleted = 0 AND created >= ?1 ORDER BY created DESC, id")
        .unwrap();
    assert!(plan.contains("assets_by_date"), "{plan}");
}

fn find_kind(kind: Shown) -> Find {
    Find {
        kind: Some(kind),
        ..Find::default()
    }
}

#[test]
fn switch_account_clears_legacy_unowned_catalog_before_binding_owner() {
    use icloud_photos::catalog::{ACCOUNT_DSID_KEY, LAST_SYNC_KEY, SYNC_TOKEN_KEY};

    // Fresh empty catalog records owner without claiming rows were cleared.
    let mut empty = Catalog::open_in_memory().unwrap();
    assert!(!empty.switch_account("111").unwrap());
    assert_eq!(empty.meta(ACCOUNT_DSID_KEY).unwrap().as_deref(), Some("111"));
    assert!(!empty.switch_account("111").unwrap());

    // Legacy catalog with cached assets/albums/sync token and no account marker
    // must be cleared before adopting the authenticated DSID.
    let mut legacy = Catalog::open_in_memory().unwrap();
    legacy.upsert_asset(&asset("OLD1", 100)).unwrap();
    legacy.set_meta(SYNC_TOKEN_KEY, Some("OLD-TOKEN")).unwrap();
    legacy.set_meta(LAST_SYNC_KEY, Some("12345")).unwrap();
    assert_eq!(legacy.meta(ACCOUNT_DSID_KEY).unwrap(), None);

    assert!(legacy.switch_account("222").unwrap());
    assert_eq!(legacy.meta(ACCOUNT_DSID_KEY).unwrap().as_deref(), Some("222"));
    assert_eq!(legacy.count().unwrap(), 0);
    assert_eq!(legacy.meta(SYNC_TOKEN_KEY).unwrap(), None);
    assert_eq!(legacy.meta(LAST_SYNC_KEY).unwrap(), None);

    // Switching from one recorded account to another clears prior rows too.
    legacy.upsert_asset(&asset("A2", 200)).unwrap();
    legacy.set_meta(SYNC_TOKEN_KEY, Some("TOK-222")).unwrap();
    assert!(legacy.switch_account("333").unwrap());
    assert_eq!(legacy.meta(ACCOUNT_DSID_KEY).unwrap().as_deref(), Some("333"));
    assert_eq!(legacy.count().unwrap(), 0);
    assert_eq!(legacy.meta(SYNC_TOKEN_KEY).unwrap(), None);
}
