use crate::support;

use icloud_photos::catalog::Catalog;
use icloud_photos::catalog::PathKind;
use icloud_photos::cloudkit::CloudKit;
use icloud_photos::config::Dirs;
use icloud_photos::sync::sync;
use icloud_photos::thumbs::{
    Downloader, Job, MAX_NOW_JOBS, Priority, Targets, fetch, fetch_detailed_with, live_ext, prune_cache,
    rename_noreplace, sweep_temporaries,
};
use icloud_photos::transport::{Result, Transport};
use serde_json::Value;
use support::{FixtureTransport, fixture, library, library as library_fixture, temp_dir};

fn synced(t: &FixtureTransport, root: &std::path::Path) -> (Catalog, Targets) {
    let dirs = Dirs::under(root);
    let mut cat = Catalog::open(&dirs.catalog()).unwrap();
    sync(&CloudKit::connect(t).unwrap(), &mut cat, false, &|_| {}).unwrap();
    (
        cat,
        Targets {
            dirs,
            library: root.join("Pictures"),
            export: false,
        },
    )
}

fn url(cat: &Catalog, id: &str, f: impl Fn(&icloud_photos::catalog::Row) -> Option<String>) -> String {
    f(&cat.asset(id).unwrap().unwrap()).unwrap()
}

/// The asset's master as the catalog has it, with no renditions.
fn master_of(cat: &Catalog, id: &str) -> icloud_photos::cloudkit::MasterInfo {
    let row = cat.asset(id).unwrap().unwrap();
    icloud_photos::cloudkit::MasterInfo {
        master_id: row.master_id,
        filename: row.filename,
        size: row.size,
        width: row.w,
        height: row.h,
        kind: row.kind,
        original: None,
        thumb: None,
        medium: None,
        live: None,
    }
}

#[test]
fn thumb_comes_from_apples_derivative_into_the_cache() {
    let tmp = temp_dir("thumb");
    let root = tmp.path();
    let t = FixtureTransport::new(library);
    let (cat, targets) = synced(&t, root);
    t.serve(&url(&cat, "ASSET-001", |r| r.thumb_url.clone()), b"\xFF\xD8thumb");

    let path = fetch(&t, &cat, &targets, "ASSET-001", Job::Thumb).unwrap();
    assert_eq!(path, root.join("cache/thumbs/ASSET-001.jpg"));
    assert_eq!(std::fs::read(&path).unwrap(), b"\xFF\xD8thumb");
    assert_eq!(cat.asset("ASSET-001").unwrap().unwrap().thumb_path, Some(path));
    // Second time: already there, no download.
    let n = t.downloads.lock().unwrap().len();
    fetch(&t, &cat, &targets, "ASSET-001", Job::Thumb).unwrap();
    assert_eq!(t.downloads.lock().unwrap().len(), n);
}

#[test]
fn original_of_a_live_photo_brings_its_video() {
    let tmp = temp_dir("live");
    let root = tmp.path();
    let t = FixtureTransport::new(library);
    let (cat, targets) = synced(&t, root);
    t.serve(&url(&cat, "ASSET-001", |r| r.orig_url.clone()), b"heic");
    t.serve(&url(&cat, "ASSET-001", |r| r.live_url.clone()), b"mov");

    let path = fetch(&t, &cat, &targets, "ASSET-001", Job::Original).unwrap();
    assert_eq!(path, root.join("Pictures/2025/09/IMG_0001.HEIC"));
    let row = cat.asset("ASSET-001").unwrap().unwrap();
    assert_eq!(row.local_path, Some(path));
    assert_eq!(row.live_path, Some(root.join("Pictures/2025/09/IMG_0001.MOV")));
    assert_eq!(std::fs::read(row.live_path.unwrap()).unwrap(), b"mov");
}

#[test]
fn same_filename_in_the_same_month_gets_a_suffix() {
    let tmp = temp_dir("collide");
    let root = tmp.path();
    let t = FixtureTransport::new(library);
    let (cat, targets) = synced(&t, root);
    // ASSET-001 and ASSET-004 are both IMG_0001.HEIC from September 2025.
    t.serve(&url(&cat, "ASSET-001", |r| r.orig_url.clone()), b"one");
    t.serve(&url(&cat, "ASSET-001", |r| r.live_url.clone()), b"mov");
    t.serve(&url(&cat, "ASSET-004", |r| r.orig_url.clone()), b"four");
    fetch(&t, &cat, &targets, "ASSET-001", Job::Original).unwrap();
    let second = fetch(&t, &cat, &targets, "ASSET-004", Job::Original).unwrap();
    assert_eq!(second, root.join("Pictures/2025/09/IMG_0001 (2).HEIC"));
    // The first asset keeps its own name on a re-plan (its file removed,
    // the catalog's record of that name is its own, not another asset's).
    let first = root.join("Pictures/2025/09/IMG_0001.HEIC");
    std::fs::remove_file(&first).unwrap();
    std::fs::remove_file(first.with_extension("MOV")).unwrap();
    assert_eq!(fetch(&t, &cat, &targets, "ASSET-001", Job::Original).unwrap(), first);
}

#[test]
fn a_small_original_with_no_preview_stands_in_for_it() {
    let tmp = temp_dir("no-medium");
    let root = tmp.path();
    let t = FixtureTransport::new(library);
    let (cat, targets) = synced(&t, root);
    // iCloud makes no resJPEGMedRes for a small JPEG or PNG (a screenshot).
    let resource = |url: &str, uti: &str| icloud_photos::cloudkit::Resource {
        url: url.into(),
        size: 1,
        file_type: Some(uti.into()),
    };
    let mut m = master_of(&cat, "ASSET-002");
    m.original = Some(resource("https://cvws.icloud-content.com/orig/png", "public.png"));
    cat.update_master(&m).unwrap();
    t.serve("https://cvws.icloud-content.com/orig/png", b"\x89PNG small");

    let path = fetch(&t, &cat, &targets, "ASSET-002", Job::Medium).unwrap();
    assert_eq!(path, root.join("cache/medium/ASSET-002.png"));
    assert_eq!(std::fs::read(&path).unwrap(), b"\x89PNG small");
    // Only the cache: the original is not counted as downloaded.
    assert_eq!(cat.asset("ASSET-002").unwrap().unwrap().local_path, None);

    // A HEIC original can't stand in: the viewer can't show it.
    std::fs::remove_file(&path).unwrap();
    m.original = Some(resource("https://cvws.icloud-content.com/orig/heic", "public.heic"));
    cat.update_master(&m).unwrap();
    assert!(fetch(&t, &cat, &targets, "ASSET-002", Job::Medium).is_err());
}

#[test]
fn a_signed_url_refused_after_its_refresh_is_not_a_refused_session() {
    let tmp = temp_dir("refused");
    let root = tmp.path();
    let t = FixtureTransport::new(library);
    let (cat, targets) = synced(&t, root);
    // A content host that answers 401 to every URL, the fresh one too.
    struct Refusing(FixtureTransport);
    impl Transport for Refusing {
        fn service_url(&self, key: &str) -> Result<String> {
            self.0.service_url(key)
        }
        fn post_json(&self, url: &str, body: &Value) -> Result<Value> {
            self.0.post_json(url, body)
        }
        fn post_file(&self, url: &str, ct: &str, path: &std::path::Path) -> Result<Value> {
            self.0.post_file(url, ct, path)
        }
        fn download(&self, url: &str, _dest: &std::path::Path) -> Result<u64> {
            self.0.downloads.lock().unwrap().push(url.to_owned());
            Err(icloud_photos::transport::Error::http(401, "denied"))
        }
    }
    let t = Refusing(t);
    let err = fetch(&t, &cat, &targets, "ASSET-002", Job::Medium).unwrap_err();
    assert_eq!(
        t.0.downloads.lock().unwrap().len(),
        2,
        "tried once more with a fresh URL"
    );
    assert!(t.0.ops().contains(&"records/lookup".to_string()));
    assert!(err.to_string().contains("HTTP 401"), "{err}");
    assert!(
        !matches!(err, icloud_photos::transport::Error::Session(_)),
        "not an icloud-session failure"
    );
}

#[test]
fn an_expired_url_refreshes_the_queued_peers_in_the_same_lookup() {
    let tmp = temp_dir("expired-batch");
    let root = tmp.path();
    let t = FixtureTransport::new(library);
    let (cat, targets) = synced(&t, root);
    // Make the stored URL look expired; lookup_m002_fresh.json has /B2/ URLs.
    let mut m = master_of(&cat, "ASSET-002");
    m.medium = Some(icloud_photos::cloudkit::Resource {
        url: "https://cvws.icloud-content.com/expired/med".into(),
        size: 1,
        file_type: None,
    });
    cat.update_master(&m).unwrap();
    let fresh = fixture("lookup_m002_fresh.json");
    let fresh_url = fresh
        .pointer("/records/0/fields/resJPEGMedRes/value/downloadURL")
        .and_then(Value::as_str)
        .unwrap();
    assert!(fresh_url.contains("/B2/"));
    t.serve(fresh_url, b"medium");

    // ASSET-002 itself, an unknown id and a duplicate are skipped; the
    // others' masters ride along, after this asset's.
    let peers = || {
        ["ASSET-001", "ASSET-002", "NOPE", "ASSET-003", "ASSET-001"]
            .map(String::from)
            .to_vec()
    };
    let path = fetch_detailed_with(&t, &cat, &targets, "ASSET-002", Job::Medium, &peers)
        .unwrap()
        .path;
    assert_eq!(std::fs::read(path).unwrap(), b"medium");
    let lookups: Vec<_> = t.calls().into_iter().filter(|c| c.op == "records/lookup").collect();
    assert_eq!(lookups.len(), 1, "one lookup for all of them");
    let names: Vec<&str> = lookups[0].body["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["recordName"].as_str().unwrap())
        .collect();
    let master = |id: &str| cat.asset(id).unwrap().unwrap().master_id;
    assert_eq!(
        names,
        vec![master("ASSET-002"), master("ASSET-001"), master("ASSET-003")]
    );
    // The fresh URL is kept for next time.
    assert_eq!(
        cat.asset("ASSET-002").unwrap().unwrap().medium_url.as_deref(),
        Some(fresh_url)
    );
}

#[test]
fn a_cancelled_job_never_runs_and_old_thumbnail_requests_give_way() {
    let tmp = temp_dir("cancel");
    let root = tmp.path();
    let t = FixtureTransport::new(library);
    let (_cat, targets) = synced(&t, root);
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    // A transport whose downloads block until released, so jobs stay queued.
    struct Gate(FixtureTransport, std::sync::Mutex<()>);
    impl Transport for Gate {
        fn service_url(&self, key: &str) -> Result<String> {
            self.0.service_url(key)
        }
        fn post_json(&self, url: &str, body: &Value) -> Result<Value> {
            self.0.post_json(url, body)
        }
        fn post_file(&self, url: &str, ct: &str, path: &std::path::Path) -> Result<Value> {
            self.0.post_file(url, ct, path)
        }
        fn download(&self, url: &str, dest: &std::path::Path) -> Result<u64> {
            drop(self.1.lock().unwrap());
            self.0.download(url, dest)
        }
    }
    let gate = std::sync::Arc::new(Gate(t, std::sync::Mutex::new(())));
    let held = gate.1.lock().unwrap();
    let pool = Downloader::start(
        gate.clone(),
        targets,
        1,
        Box::new(move |e| tx.lock().unwrap().send(e).unwrap()),
    );
    pool.enqueue("ASSET-001", Job::Thumb, Priority::Now);
    // Wait for the worker to take it (it then blocks in download).
    while pool.queued() > 0 {
        std::thread::yield_now();
    }
    pool.enqueue("ASSET-002", Job::Thumb, Priority::Now);
    pool.enqueue("ASSET-003", Job::Thumb, Priority::Now);
    pool.cancel("ASSET-002", Job::Thumb);
    pool.cancel("ASSET-001", Job::Thumb); // running: finishes anyway
    assert_eq!(pool.queued(), 1);
    // Flood with more than the cap: the oldest thumbnail requests are dropped.
    for i in 0..MAX_NOW_JOBS + 10 {
        pool.enqueue(&format!("FLOOD-{i}"), Job::Thumb, Priority::Now);
    }
    assert_eq!(pool.queued(), MAX_NOW_JOBS);
    // A dropped job can be asked for again.
    pool.enqueue("ASSET-003", Job::Thumb, Priority::Now);
    assert_eq!(pool.queued(), MAX_NOW_JOBS);
    drop(held);
    let mut ran = Vec::new();
    while let Ok(e) = rx.recv_timeout(std::time::Duration::from_secs(5)) {
        ran.push(e.id);
        if ran.len() == MAX_NOW_JOBS + 1 {
            break;
        }
    }
    assert_eq!(ran.len(), MAX_NOW_JOBS + 1);
    assert_eq!(ran[0], "ASSET-001");
    assert_eq!(ran[1], "ASSET-003", "newest request first");
    assert!(!ran.contains(&"ASSET-002".to_string()), "cancelled");
    assert!(!ran.contains(&"FLOOD-0".to_string()), "dropped as stale");
}

#[test]
fn missing_rendition_is_an_error_not_a_panic() {
    let tmp = temp_dir("missing");
    let root = tmp.path();
    let t = FixtureTransport::new(library);
    let (cat, targets) = synced(&t, root);
    assert!(
        fetch(&t, &cat, &targets, "ASSET-001", Job::Thumb).is_err(),
        "404 from the content host"
    );
    assert!(fetch(&t, &cat, &targets, "NOPE", Job::Thumb).is_err());
}

#[test]
fn live_names() {
    assert_eq!(live_ext(Some("com.apple.quicktime-movie")), ".MOV");
    assert_eq!(live_ext(Some("public.mpeg-4")), ".MP4");
    assert_eq!(live_ext(None), ".MOV");
}

fn serve_originals(t: &FixtureTransport, cat: &Catalog) {
    t.serve(&url(cat, "ASSET-001", |r| r.orig_url.clone()), b"one");
    t.serve(&url(cat, "ASSET-001", |r| r.live_url.clone()), b"mov");
    t.serve(&url(cat, "ASSET-004", |r| r.orig_url.clone()), b"four");
}

#[test]
fn a_fresh_install_gets_its_directories() {
    let tmp = temp_dir("fresh");
    let root = tmp.path();
    let t = FixtureTransport::new(library);
    let (cat, targets) = synced(&t, root);
    // Like icloud-session, the fixture transport creates no directories.
    t.serve("https://x/probe", b"x");
    let err = t
        .download("https://x/probe", &root.join("missing/probe.jpg"))
        .unwrap_err();
    assert!(
        matches!(err, icloud_photos::transport::Error::Io(ref e) if e.kind() == std::io::ErrorKind::NotFound),
        "{err}"
    );

    t.serve(&url(&cat, "ASSET-001", |r| r.thumb_url.clone()), b"thumb");
    t.serve(&url(&cat, "ASSET-001", |r| r.medium_url.clone()), b"medium");
    serve_originals(&t, &cat);
    assert!(!root.join("cache").exists() && !targets.library.exists());
    assert_eq!(
        fetch(&t, &cat, &targets, "ASSET-001", Job::Thumb).unwrap(),
        root.join("cache/thumbs/ASSET-001.jpg")
    );
    assert_eq!(
        fetch(&t, &cat, &targets, "ASSET-001", Job::Medium).unwrap(),
        root.join("cache/medium/ASSET-001.jpg")
    );
    assert_eq!(
        fetch(&t, &cat, &targets, "ASSET-001", Job::Original).unwrap(),
        targets.library.join("2025/09/IMG_0001.HEIC")
    );
    let leftovers: Vec<_> = std::fs::read_dir(targets.library.join("2025/09"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(leftovers.len(), 2, "photo and video, no temp files: {leftovers:?}");
}

#[test]
fn files_already_on_disk_are_never_overwritten() {
    let tmp = temp_dir("disk");
    let root = tmp.path();
    let t = FixtureTransport::new(library);
    let (cat, targets) = synced(&t, root);
    serve_originals(&t, &cat);
    // A lost catalog, or the user's own files: neither is in the catalog.
    let month = targets.library.join("2025/09");
    std::fs::create_dir_all(&month).unwrap();
    std::fs::write(month.join("IMG_0001.HEIC"), b"mine").unwrap();
    std::fs::write(month.join("IMG_0001 (2).MOV"), b"my video").unwrap();

    let photo = fetch(&t, &cat, &targets, "ASSET-001", Job::Original).unwrap();
    // (2) is out: its video name is taken. The pair moves to (3) together.
    assert_eq!(photo, month.join("IMG_0001 (3).HEIC"));
    assert_eq!(
        cat.asset("ASSET-001").unwrap().unwrap().live_path,
        Some(month.join("IMG_0001 (3).MOV"))
    );
    assert_eq!(std::fs::read(month.join("IMG_0001.HEIC")).unwrap(), b"mine");
    assert_eq!(std::fs::read(month.join("IMG_0001 (2).MOV")).unwrap(), b"my video");
    // The next same-named asset still avoids every one of them.
    assert_eq!(
        fetch(&t, &cat, &targets, "ASSET-004", Job::Original).unwrap(),
        month.join("IMG_0001 (2).HEIC")
    );
}

#[test]
fn a_download_the_catalog_does_not_know_of_is_recorded_not_fetched_again() {
    let tmp = temp_dir("adopt");
    let root = tmp.path();
    let t = FixtureTransport::new(library);
    let (cat, targets) = synced(&t, root);
    // As long as iCloud says each is: the photo and the video of ASSET-001.
    let row = cat.asset("ASSET-001").unwrap().unwrap();
    assert!(row.size > 0 && row.live_size > 0 && row.size != row.live_size);
    t.serve(&row.orig_url.clone().unwrap(), &vec![1; row.size as usize]);
    t.serve(&row.live_url.clone().unwrap(), &vec![2; row.live_size as usize]);
    let photo = fetch(&t, &cat, &targets, "ASSET-001", Job::Original).unwrap();
    let video = photo.with_extension("MOV");
    let month = photo.parent().unwrap().to_owned();
    let forget = || {
        for kind in [PathKind::Original, PathKind::Live] {
            cat.set_path("ASSET-001", kind, None).unwrap();
        }
    };

    // The catalog lost them (deleted, or the download was cut off before
    // its paths were recorded): the files are taken up as they are.
    forget();
    let n = t.downloads.lock().unwrap().len();
    assert_eq!(fetch(&t, &cat, &targets, "ASSET-001", Job::Original).unwrap(), photo);
    assert_eq!(t.downloads.lock().unwrap().len(), n, "nothing is downloaded");
    let row = cat.asset("ASSET-001").unwrap().unwrap();
    assert_eq!(
        (row.local_path, row.live_path),
        (Some(photo.clone()), Some(video.clone()))
    );
    assert_eq!(std::fs::read_dir(&month).unwrap().count(), 2);

    // Only the video's path lost: the photo's record stays, the video is taken up.
    cat.set_path("ASSET-001", PathKind::Live, None).unwrap();
    fetch(&t, &cat, &targets, "ASSET-001", Job::Original).unwrap();
    assert_eq!(t.downloads.lock().unwrap().len(), n);
    assert_eq!(cat.asset("ASSET-001").unwrap().unwrap().live_path, Some(video.clone()));

    // A file of that name and another size is somebody else's: left as it
    // is, and the download takes a numbered name, video and all.
    forget();
    std::fs::write(&photo, b"mine").unwrap();
    let second = fetch(&t, &cat, &targets, "ASSET-001", Job::Original).unwrap();
    assert_eq!(second, month.join("IMG_0001 (2).HEIC"));
    assert_eq!(std::fs::read(&photo).unwrap(), b"mine");
    assert_eq!(
        cat.asset("ASSET-001").unwrap().unwrap().live_path,
        Some(month.join("IMG_0001 (2).MOV"))
    );
    assert_eq!(std::fs::read(&video).unwrap(), vec![2; row.live_size as usize]);

    // A file another asset has is never taken, whatever its size.
    forget();
    cat.set_path("ASSET-004", PathKind::Original, Some(&second)).unwrap();
    std::fs::remove_file(month.join("IMG_0001 (2).MOV")).unwrap();
    let third = fetch(&t, &cat, &targets, "ASSET-001", Job::Original).unwrap();
    assert_eq!(third, month.join("IMG_0001 (3).HEIC"));
}

#[test]
fn exporting_again_finds_the_numbered_copy_it_made() {
    let tmp = temp_dir("export-again");
    let root = tmp.path();
    let t = FixtureTransport::new(library);
    let (cat, targets) = synced(&t, root);
    serve_originals(&t, &cat);
    // Two photos of one name and month, both in the library.
    for id in ["ASSET-001", "ASSET-004"] {
        fetch(&t, &cat, &targets, id, Job::Original).unwrap();
    }
    let out = Targets {
        library: root.join("out"),
        export: true,
        ..targets
    };
    let export = || ["ASSET-001", "ASSET-004"].map(|id| fetch(&t, &cat, &out, id, Job::Original).unwrap());
    let month = out.library.join("2025/09");
    let first = export();
    assert_eq!(first, [month.join("IMG_0001.HEIC"), month.join("IMG_0001 (2).HEIC")]);
    assert_eq!(export(), first, "the second photo is not exported again as (3)");
    assert_eq!(std::fs::read_dir(&month).unwrap().count(), 3, "two photos and a video");
}

#[test]
fn a_live_video_never_lands_on_another_assets_file() {
    let tmp = temp_dir("live-collide");
    let root = tmp.path();
    let t = FixtureTransport::new(library);
    let (cat, targets) = synced(&t, root);
    serve_originals(&t, &cat);
    let month = targets.library.join("2025/09");
    // Another asset already owns IMG_0001.MOV (say, a video of that name).
    cat.set_path("ASSET-003", PathKind::Original, Some(&month.join("IMG_0001.MOV")))
        .unwrap();
    fetch(&t, &cat, &targets, "ASSET-004", Job::Original).unwrap();
    let photo = fetch(&t, &cat, &targets, "ASSET-001", Job::Original).unwrap();
    let row = cat.asset("ASSET-001").unwrap().unwrap();
    assert_eq!(photo, month.join("IMG_0001 (2).HEIC"));
    assert_eq!(
        row.live_path,
        Some(month.join("IMG_0001 (2).MOV")),
        "the video shares the photo's unique stem"
    );
}

/// Holds every download long enough for concurrent jobs to overlap.
struct Slow<'a>(&'a FixtureTransport);

impl Transport for Slow<'_> {
    fn service_url(&self, key: &str) -> Result<String> {
        self.0.service_url(key)
    }
    fn post_json(&self, url: &str, body: &Value) -> Result<Value> {
        self.0.post_json(url, body)
    }
    fn post_file(&self, url: &str, content_type: &str, path: &std::path::Path) -> Result<Value> {
        self.0.post_file(url, content_type, path)
    }
    fn download(&self, url: &str, dest: &std::path::Path) -> Result<u64> {
        std::thread::sleep(std::time::Duration::from_millis(150));
        self.0.download(url, dest)
    }
}

#[test]
fn concurrent_downloads_of_the_same_name_get_different_files() {
    let tmp = temp_dir("concurrent");
    let root = tmp.path();
    let t = FixtureTransport::new(library);
    let (cat, targets) = synced(&t, root);
    serve_originals(&t, &cat);
    let slow = Slow(&t);
    let (a, b) = std::thread::scope(|s| {
        let job = |id: &'static str| {
            let (slow, targets) = (&slow, &targets);
            s.spawn(move || {
                let cat = Catalog::open(&targets.dirs.catalog()).unwrap();
                fetch(slow, &cat, targets, id, Job::Original).unwrap()
            })
        };
        let (a, b) = (job("ASSET-001"), job("ASSET-004"));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(a, b);
    assert_eq!(std::fs::read(&a).unwrap(), b"one");
    assert_eq!(std::fs::read(&b).unwrap(), b"four");
}

#[test]
fn a_failed_live_video_keeps_the_photo_and_retries_only_the_video() {
    let tmp = temp_dir("live-retry");
    let root = tmp.path();
    let t = FixtureTransport::new(library);
    let (cat, targets) = synced(&t, root);
    let (orig, live) = (
        url(&cat, "ASSET-001", |r| r.orig_url.clone()),
        url(&cat, "ASSET-001", |r| r.live_url.clone()),
    );
    t.serve(&orig, b"heic");

    let first = fetch_detailed_with(&t, &cat, &targets, "ASSET-001", Job::Original, &Vec::new).unwrap();
    assert!(first.live_error.is_some(), "the video 404s");
    let row = cat.asset("ASSET-001").unwrap().unwrap();
    assert_eq!(row.local_path, Some(first.path.clone()), "the photo is recorded anyway");
    assert_eq!(row.live_path, None);

    t.serve(&live, b"mov");
    let n = t.downloads.lock().unwrap().len();
    let second = fetch_detailed_with(&t, &cat, &targets, "ASSET-001", Job::Original, &Vec::new).unwrap();
    assert!(second.live_error.is_none());
    assert_eq!(second.path, first.path);
    assert_eq!(
        t.downloads.lock().unwrap()[n..],
        [live],
        "only the video is fetched again"
    );
    assert_eq!(
        cat.asset("ASSET-001").unwrap().unwrap().live_path,
        Some(first.path.with_extension("MOV"))
    );
}

#[test]
fn rename_noreplace_refuses_to_replace() {
    let tmp = temp_dir("noreplace");
    let dir = tmp.path();
    let (a, b) = (dir.join("a"), dir.join("b"));
    std::fs::write(&a, b"new").unwrap();
    std::fs::write(&b, b"old").unwrap();
    assert_eq!(
        rename_noreplace(&a, &b).unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(std::fs::read(&b).unwrap(), b"old");
    std::fs::remove_file(&b).unwrap();
    rename_noreplace(&a, &b).unwrap();
    assert_eq!(std::fs::read(&b).unwrap(), b"new");
    assert!(!a.exists());
}

#[test]
fn prune_drops_removed_assets_and_the_oldest_mediums() {
    let tmp = temp_dir("prune");
    let root = tmp.path();
    let t = FixtureTransport::new(library);
    let (cat, targets) = synced(&t, root);
    for id in ["ASSET-001", "ASSET-002", "ASSET-004"] {
        t.serve(&url(&cat, id, |r| r.thumb_url.clone()), b"thumb");
        t.serve(&url(&cat, id, |r| r.medium_url.clone()), &[0u8; 100]);
        fetch(&t, &cat, &targets, id, Job::Thumb).unwrap();
        fetch(&t, &cat, &targets, id, Job::Medium).unwrap();
    }
    let medium = |id: &str| root.join(format!("cache/medium/{id}.jpg"));
    let age = |id: &str, secs: u64| {
        let f = std::fs::File::options().write(true).open(medium(id)).unwrap();
        f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(secs))
            .unwrap();
    };
    age("ASSET-002", 300);
    age("ASSET-004", 100);
    cat.mark_deleted("ASSET-001", None).unwrap();

    // ASSET-001 left the library; then 200 bytes of medium JPEGs over a
    // 150-byte cap lose the oldest.
    let removed = prune_cache(&cat, &targets.dirs, 150).unwrap();
    assert_eq!(removed, 3);
    let gone = cat.asset("ASSET-001").unwrap().unwrap();
    assert_eq!((gone.thumb_path, gone.medium_path), (None, None));
    assert!(!root.join("cache/thumbs/ASSET-001.jpg").exists() && !medium("ASSET-001").exists());
    assert!(!medium("ASSET-002").exists());
    assert_eq!(cat.asset("ASSET-002").unwrap().unwrap().medium_path, None);
    assert!(
        root.join("cache/thumbs/ASSET-002.jpg").exists(),
        "thumbs of live assets stay"
    );
    assert!(medium("ASSET-004").exists());

    // A file already gone (the cache cleared by hand) is forgotten, not counted.
    std::fs::remove_file(root.join("cache/thumbs/ASSET-002.jpg")).unwrap();
    cat.mark_deleted("ASSET-002", None).unwrap();
    assert_eq!(prune_cache(&cat, &targets.dirs, 150).unwrap(), 0);
    assert_eq!(cat.asset("ASSET-002").unwrap().unwrap().thumb_path, None);
}

#[test]
fn the_temporaries_of_killed_downloads_are_swept_once_stale() {
    let tmp = temp_dir("sweep");
    let root = tmp.path();
    let library = root.join("Pictures");
    let month = library.join("2025/09");
    std::fs::create_dir_all(&month).unwrap();
    let day = std::time::Duration::from_secs(24 * 60 * 60);
    let put = |path: &std::path::Path, age: std::time::Duration| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"partial").unwrap();
        let f = std::fs::File::options().write(true).open(path).unwrap();
        f.set_modified(std::time::SystemTime::now() - age).unwrap();
    };
    let ours = ".icloud-photos-0123456789abcdef0123456789abcdef.part";
    let sessions = format!(".{ours}.4242.7.tmp");
    let old = day + std::time::Duration::from_secs(60);
    let fresh = std::time::Duration::from_secs(60);
    // Left by killed downloads, long ago.
    let stale = [month.join(ours), month.join(&sessions)];
    // A running download's (written a minute ago), and everything that is
    // not this app's temporary file or not where downloads go, however old.
    let kept = [
        library.join("2025/10").join(ours),
        library.join("2025/10").join(&sessions),
        month.join("IMG_0001.HEIC"),
        month.join(".icloud-photos-notes.part"),
        month.join(".icloud-photos-0123456789abcdef0123456789abcdef.part.jpg"),
        month.join(format!(".{ours}.tmp")),
        month.join(".hidden.4242.7.tmp"),
        library.join(ours),
        library.join("2025").join(ours),
        library.join("holiday/09").join(ours),
        month.join("deeper").join(ours),
    ];
    for p in &stale {
        put(p, old);
    }
    for (i, p) in kept.iter().enumerate() {
        put(p, if i < 2 { fresh } else { old });
    }
    // A link to a folder is not followed.
    put(&root.join("elsewhere/09").join(ours), old);
    std::os::unix::fs::symlink(root.join("elsewhere"), library.join("2024")).unwrap();

    assert_eq!(sweep_temporaries(&library, day), 2);
    assert!(stale.iter().all(|p| !p.exists()));
    for p in &kept {
        assert!(p.exists(), "{}", p.display());
    }
    assert!(root.join("elsewhere/09").join(ours).exists());
    assert_eq!(sweep_temporaries(&library, day), 0);
    assert_eq!(sweep_temporaries(&root.join("no-such-folder"), day), 0);

    // Starting a download run sweeps the library folder.
    put(&month.join(ours), old);
    let t = FixtureTransport::new(library_fixture);
    let (_cat, targets) = synced(&t, root);
    let pool = Downloader::start(std::sync::Arc::new(t), targets, 1, Box::new(|_| {}));
    let swept = |p: &std::path::Path| {
        (0..500).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            !p.exists()
        })
    };
    assert!(swept(&month.join(ours)), "swept when the pool starts");

    // And a library folder chosen in the preferences, at once.
    let other = root.join("Other");
    put(&other.join("2026/01").join(ours), old);
    pool.set_library(other.clone());
    assert!(swept(&other.join("2026/01").join(ours)), "swept when chosen");
}
