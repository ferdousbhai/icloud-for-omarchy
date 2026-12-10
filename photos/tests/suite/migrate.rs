//! The one-time move of the library from `<Pictures>/icloud-photos` (the
//! old default) straight into `<Pictures>`.

use crate::support;

use std::path::{Path, PathBuf};

use icloud_photos::catalog::{Catalog, PathKind};
use icloud_photos::cloudkit::CloudKit;
use icloud_photos::config::{Dirs, DownloadMode, Settings};
use icloud_photos::migrate::{self, MOVED_KEY};
use icloud_photos::sync::sync;
use support::{FixtureTransport, library, temp_dir};

/// A synced catalog under `root`, and `root/Pictures`.
fn setup(root: &Path) -> (Dirs, PathBuf) {
    let dirs = Dirs::under(root);
    let mut cat = Catalog::open(&dirs.catalog()).unwrap();
    sync(
        &CloudKit::connect(&FixtureTransport::new(library)).unwrap(),
        &mut cat,
        false,
        &|_| {},
    )
    .unwrap();
    let pictures = root.join("Pictures");
    std::fs::create_dir_all(&pictures).unwrap();
    (dirs, pictures)
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// A downloaded original, on disk and recorded in the catalog.
fn downloaded(dirs: &Dirs, id: &str, kind: PathKind, path: &Path, bytes: &[u8]) {
    write(path, bytes);
    Catalog::open(&dirs.catalog())
        .unwrap()
        .set_path(id, kind, Some(path))
        .unwrap();
}

fn paths(dirs: &Dirs, id: &str) -> (Option<PathBuf>, Option<PathBuf>) {
    let row = Catalog::open(&dirs.catalog()).unwrap().asset(id).unwrap().unwrap();
    (row.local_path, row.live_path)
}

fn save(dirs: &Dirs, library_dir: PathBuf) {
    Settings {
        library_dir,
        download: DownloadMode::All,
    }
    .save(dirs)
    .unwrap();
}

#[test]
fn the_old_default_library_moves_into_pictures_with_its_catalog_paths() {
    let tmp = temp_dir("migrate-default");
    let (dirs, pictures) = setup(tmp.path());
    let old = pictures.join("icloud-photos");
    downloaded(
        &dirs,
        "ASSET-001",
        PathKind::Original,
        &old.join("2025/09/IMG_0001.HEIC"),
        b"heic",
    );
    downloaded(
        &dirs,
        "ASSET-001",
        PathKind::Live,
        &old.join("2025/09/IMG_0001.MOV"),
        b"mov",
    );
    write(&pictures.join("screenshot-2026-10-10.png"), b"png");

    let settings = migrate::run(&dirs, &pictures);

    assert_eq!(settings.library_dir, pictures);
    assert!(!old.exists());
    assert_eq!(std::fs::read(pictures.join("2025/09/IMG_0001.HEIC")).unwrap(), b"heic");
    assert_eq!(
        paths(&dirs, "ASSET-001"),
        (
            Some(pictures.join("2025/09/IMG_0001.HEIC")),
            Some(pictures.join("2025/09/IMG_0001.MOV"))
        )
    );
    // The user's own files are not touched, and no settings file appears.
    assert_eq!(
        std::fs::read(pictures.join("screenshot-2026-10-10.png")).unwrap(),
        b"png"
    );
    assert!(!dirs.settings().exists());
    let cat = Catalog::open(&dirs.catalog()).unwrap();
    assert!(cat.meta(MOVED_KEY).unwrap().is_some());
    // A second start finds nothing to do.
    assert_eq!(migrate::run(&dirs, &pictures).library_dir, pictures);
    assert_eq!(
        paths(&dirs, "ASSET-001").0,
        Some(pictures.join("2025/09/IMG_0001.HEIC"))
    );
}

#[test]
fn a_saved_old_default_is_moved_and_rewritten() {
    let tmp = temp_dir("migrate-saved");
    let (dirs, pictures) = setup(tmp.path());
    let old = pictures.join("icloud-photos");
    downloaded(
        &dirs,
        "ASSET-001",
        PathKind::Original,
        &old.join("2025/09/IMG_0001.HEIC"),
        b"heic",
    );
    save(&dirs, old.clone());

    let settings = migrate::run(&dirs, &pictures);

    assert_eq!(settings.library_dir, pictures);
    assert_eq!(settings.download, DownloadMode::All);
    assert_eq!(Settings::saved(&dirs), Some(settings));
    assert!(!old.exists());
    assert_eq!(
        paths(&dirs, "ASSET-001").0,
        Some(pictures.join("2025/09/IMG_0001.HEIC"))
    );
}

#[test]
fn an_existing_year_folder_is_merged_and_a_collision_left_in_place() {
    let tmp = temp_dir("migrate-merge");
    let (dirs, pictures) = setup(tmp.path());
    let old = pictures.join("icloud-photos");
    // The user's own 2025 folder, with a file of the same name as a download.
    write(&pictures.join("2025/09/IMG_0001.HEIC"), b"mine");
    write(&pictures.join("2025/12/party.jpg"), b"party");
    downloaded(
        &dirs,
        "ASSET-001",
        PathKind::Original,
        &old.join("2025/09/IMG_0001.HEIC"),
        b"heic",
    );
    downloaded(
        &dirs,
        "ASSET-002",
        PathKind::Original,
        &old.join("2025/09/IMG_0002.JPG"),
        b"jpg",
    );
    write(&old.join("2024/01/IMG_0100.JPG"), b"old");

    assert_eq!(migrate::run(&dirs, &pictures).library_dir, pictures);

    // Moved: a whole year, and a file into the existing month folder.
    assert_eq!(std::fs::read(pictures.join("2024/01/IMG_0100.JPG")).unwrap(), b"old");
    assert_eq!(std::fs::read(pictures.join("2025/09/IMG_0002.JPG")).unwrap(), b"jpg");
    assert_eq!(paths(&dirs, "ASSET-002").0, Some(pictures.join("2025/09/IMG_0002.JPG")));
    // Nothing replaced: the collision stays where it was, and so does its
    // catalog path; the old folder is kept because it is not empty.
    assert_eq!(std::fs::read(pictures.join("2025/09/IMG_0001.HEIC")).unwrap(), b"mine");
    assert_eq!(std::fs::read(old.join("2025/09/IMG_0001.HEIC")).unwrap(), b"heic");
    assert_eq!(paths(&dirs, "ASSET-001").0, Some(old.join("2025/09/IMG_0001.HEIC")));
    assert_eq!(std::fs::read(pictures.join("2025/12/party.jpg")).unwrap(), b"party");
    assert!(!old.join("2024").exists());

    // The move ran once: what was left is not looked at again.
    write(&old.join("2023/late.jpg"), b"late");
    assert_eq!(migrate::run(&dirs, &pictures).library_dir, pictures);
    assert!(old.join("2023/late.jpg").exists());
    assert!(!pictures.join("2023").exists());
}

#[test]
fn a_library_folder_the_user_chose_is_left_alone() {
    let tmp = temp_dir("migrate-custom");
    let root = tmp.path();
    let dirs = Dirs::under(root);
    let pictures = root.join("Pictures");
    let old = pictures.join("icloud-photos");
    write(&old.join("2025/09/IMG_0001.HEIC"), b"heic");
    let chosen = root.join("Photos");
    save(&dirs, chosen.clone());

    let settings = migrate::run(&dirs, &pictures);

    assert_eq!(settings.library_dir, chosen);
    assert_eq!(Settings::saved(&dirs), Some(settings));
    assert!(old.join("2025/09/IMG_0001.HEIC").exists());
    assert!(!pictures.join("2025").exists());
    assert!(!dirs.catalog().exists());
}

#[test]
fn the_old_folder_chosen_after_the_move_is_the_users_choice() {
    let tmp = temp_dir("migrate-rechosen");
    let (dirs, pictures) = setup(tmp.path());
    let old = pictures.join("icloud-photos");
    write(&old.join("2025/09/IMG_0001.HEIC"), b"heic");
    save(&dirs, old.clone());
    assert_eq!(migrate::run(&dirs, &pictures).library_dir, pictures);
    assert!(!old.exists());

    // `config --library-dir ~/Pictures/icloud-photos`, after the move: kept,
    // with the folder there or not, and nothing in it moves.
    save(&dirs, old.clone());
    assert_eq!(migrate::run(&dirs, &pictures).library_dir, old);
    write(&old.join("2026/01/IMG_0200.JPG"), b"new");
    assert_eq!(migrate::run(&dirs, &pictures).library_dir, old);
    assert_eq!(Settings::saved(&dirs).unwrap().library_dir, old);
    assert!(old.join("2026/01/IMG_0200.JPG").exists() && !pictures.join("2026").exists());
}

#[test]
fn with_nothing_to_move_the_old_folder_can_be_chosen_too() {
    let tmp = temp_dir("migrate-fresh");
    let (dirs, pictures) = setup(tmp.path());
    let old = pictures.join("icloud-photos");
    // A first start with no old folder: nothing moves, and that is recorded.
    assert_eq!(migrate::run(&dirs, &pictures).library_dir, pictures);
    assert!(!dirs.settings().exists());
    save(&dirs, old.clone());
    write(&old.join("2026/01/IMG_0200.JPG"), b"new");
    assert_eq!(migrate::run(&dirs, &pictures).library_dir, old);
    assert!(old.join("2026/01/IMG_0200.JPG").exists());
}

#[test]
fn a_missing_download_is_followed_only_to_its_own_file() {
    let tmp = temp_dir("migrate-follow");
    let (dirs, pictures) = setup(tmp.path());
    let old = pictures.join("icloud-photos");
    let (heic, mov) = ("2025/09/IMG_0001.HEIC", "2025/09/IMG_0001.MOV");
    // ASSET-001's photo and video are recorded in the old folder, but the
    // user deleted both there. Files of those names in Pictures are not
    // them: the photo's is ASSET-002's download (of the same size), the
    // video's the user's own (and the catalog knows no size for the video).
    for (id, kind, path) in [
        ("ASSET-001", PathKind::Original, old.join(heic)),
        ("ASSET-001", PathKind::Live, old.join(mov)),
        ("ASSET-002", PathKind::Original, pictures.join(heic)),
    ] {
        downloaded(&dirs, id, kind, &path, b"same");
    }
    write(&pictures.join(mov), b"mine");
    for p in [heic, mov] {
        std::fs::remove_file(old.join(p)).unwrap();
    }
    let db = rusqlite::Connection::open(dirs.catalog()).unwrap();
    db.execute(
        "UPDATE assets SET size = 4, live_size = 0 WHERE id IN ('ASSET-001', 'ASSET-002')",
        [],
    )
    .unwrap();

    assert_eq!(migrate::run(&dirs, &pictures).library_dir, pictures);

    assert_eq!(paths(&dirs, "ASSET-002").0, Some(pictures.join(heic)));
    assert_eq!(paths(&dirs, "ASSET-001"), (Some(old.join(heic)), Some(old.join(mov))));
    assert_eq!(std::fs::read(pictures.join(mov)).unwrap(), b"mine");
}
