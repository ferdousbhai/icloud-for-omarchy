//! End-to-end tests for `icloud bar`: local-only single-invocation snapshot
//! across Drive, Photos, Notes and Find My, with zero D-Bus/network dependency
//! and bounded output well under the bar widget's 64 KiB read cap.

use std::fs;
use std::process::Command;

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_icloud");

fn run_bar(home: &icloud_session::temp::TempDir, args: &[&str]) -> std::process::Output {
    let root = home.path();
    Command::new(BIN)
        .args(args)
        .env_clear()
        .env("HOME", root.join("home"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_RUNTIME_DIR", root.join("run"))
        // No DBUS_SESSION_BUS_ADDRESS: `icloud bar` must never require icloud-sessiond.
        .output()
        .unwrap()
}

#[test]
fn bar_returns_local_snapshot_for_empty_and_populated_apps_under_cap() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let root = tmp.path();
    for d in ["home", "data", "state", "cache", "config", "run"] {
        fs::create_dir_all(root.join(d)).unwrap();
    }

    // Empty machine: succeeds cleanly with zero counts, without creating state.db or catalog.db.
    let out = run_bar(&tmp, &["bar", "--quiet"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let empty: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(empty["drive"]["sync"], "off");
    assert_eq!(empty["drive"]["files"], 0);
    assert_eq!(empty["photos"]["assets"], 0);
    assert_eq!(empty["recent_photos"], json!([]));
    assert_eq!(empty["notes"]["cloned"], false);
    assert_eq!(empty["notes"]["sync_tool"], true);
    assert_eq!(empty["recent_notes"], json!([]));
    assert_eq!(empty["findmy"], json!([]));
    assert!(!root.join("state/icloud-drive/state.db").exists());
    assert!(!root.join("data/icloud-photos/catalog.db").exists());

    // Populate Drive state.db, Photos catalog.db, Notes vault, and Find My seen.json.
    let drive_state = icloud_drive::state::State::open(&root.join("state/icloud-drive")).unwrap();
    drive_state.set_meta("last_sync_ms", "1760000000000").unwrap();
    drop(drive_state);

    let photos_dir = root.join("data/icloud-photos");
    fs::create_dir_all(&photos_dir).unwrap();
    let cat = icloud_photos::catalog::Catalog::open(&photos_dir.join("catalog.db")).unwrap();
    cat.set_meta("last_sync", Some("1760000100")).unwrap();
    let thumb_dir = root.join("cache/icloud-photos/thumbs");
    fs::create_dir_all(&thumb_dir).unwrap();
    let thumb = thumb_dir.join("P1.jpg");
    fs::write(&thumb, b"jpg").unwrap();
    for i in 1..=7u32 {
        let a = icloud_photos::cloudkit::Asset {
            id: format!("P{i}"),
            change_tag: Some("t".into()),
            created: 1760000000 + i64::from(i),
            deleted: false,
            details: Default::default(),
            master: icloud_photos::cloudkit::MasterInfo {
                master_id: format!("M{i}"),
                filename: format!("IMG_{i}.HEIC"),
                size: 1000,
                width: 100,
                height: 100,
                kind: icloud_photos::cloudkit::Kind::Photo,
                original: None,
                thumb: None,
                medium: None,
                live: None,
            },
        };
        cat.upsert_asset(&a).unwrap();
    }
    cat.set_path("P7", icloud_photos::catalog::PathKind::Thumb, Some(&thumb))
        .unwrap();
    drop(cat);

    let vault = root.join("home/Documents/Notes");
    fs::create_dir_all(vault.join(".icloud-notes")).unwrap();
    fs::write(vault.join(".icloud-notes/state.json"), r#"{"notes":{}}"#).unwrap();
    for i in 1..=5u32 {
        let p = vault.join(format!("Note {i}.md"));
        let body = if i == 2 {
            format!("# Note {i}\n<<<<<<< Local\na\n=======\nb\n>>>>>>> iCloud\n")
        } else {
            format!("# Note {i}\nhello {i}\n")
        };
        fs::write(&p, body).unwrap();
    }

    let findmy_dir = root.join("data/icloud-findmy");
    fs::create_dir_all(&findmy_dir).unwrap();
    fs::write(
        findmy_dir.join("devices.json"),
        json!({
            "version": 1,
            "at": 1760000200,
            "devices": [
                {"id": "dev1==", "name": "iPhone", "model": "iPhone", "class": "iPhone", "battery_percent": 85, "charging": false, "online": true, "lost_mode": false, "can_play_sound": true, "can_lost_mode": true, "last_fix": null}
            ]
        })
        .to_string(),
    )
    .unwrap();

    // Run `icloud bar --quiet` once and verify all sections and the <64 KiB cap.
    let out = run_bar(&tmp, &["bar", "--quiet"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(
        out.stdout.len() < 65_536,
        "bar output too large: {} bytes",
        out.stdout.len()
    );
    let data: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(data["drive"]["sync"], "off");
    assert!(data["drive"]["last_sync"].is_string());
    assert_eq!(data["photos"]["assets"], 7);
    assert_eq!(data["photos"]["last_sync_unix"], 1760000100);
    let recent_photos = data["recent_photos"].as_array().unwrap();
    assert_eq!(recent_photos.len(), 5);
    assert_eq!(recent_photos[0]["id"], "P7");
    assert_eq!(recent_photos[0]["thumb_path"], thumb.display().to_string());
    assert_eq!(data["notes"]["cloned"], true);
    assert_eq!(data["notes"]["notes"], 5);
    assert_eq!(data["notes"]["conflicts"], 1);
    assert_eq!(data["recent_notes"].as_array().unwrap().len(), 3);
    assert_eq!(data["findmy"].as_array().unwrap().len(), 1);
    assert_eq!(data["findmy"][0]["name"], "iPhone");

    // Envelope (`--json`) and human (`--styled`) modes work too.
    let env_out = run_bar(&tmp, &["bar", "--json"]);
    assert!(env_out.status.success());
    let env_doc: Value = serde_json::from_slice(&env_out.stdout).unwrap();
    assert_eq!(env_doc["ok"], true);
    assert!(env_doc["summary"].as_str().unwrap().contains("7 items"));

    let styled = run_bar(&tmp, &["bar", "--styled"]);
    assert!(styled.status.success());
    let text = String::from_utf8_lossy(&styled.stdout);
    assert!(text.contains("Photos:  7 items"), "{text}");
    assert!(text.contains("Notes:   5 notes"), "{text}");
}
