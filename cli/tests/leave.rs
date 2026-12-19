//! `icloud leave --dry-run`, run as the built binary with stand-ins for the apps' windows (which say an app is
//! installed) and Omacloud, and HOME in a temp directory: each app's state, nothing changed.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use serde_json::Value;

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn dry_run_lists_each_app_and_photos() {
    let tmp = icloud_session::temp::tempdir().unwrap();
    let (bin, home) = (tmp.path().join("bin"), tmp.path().join("home"));
    std::fs::create_dir_all(&bin).unwrap();
    // Notes and Photos are installed (their windows are there), Reminders is not.
    for app in ["icloud-notes-app", "icloud-photos-app"] {
        script(&bin.join(app), "exit 1");
    }
    // Photos is in use (a catalog); Notes isn't (no cloned vault)
    let data = home.join(".local/share");
    std::fs::create_dir_all(data.join("icloud-photos")).unwrap();
    std::fs::write(data.join("icloud-photos/catalog.db"), b"").unwrap();
    std::fs::create_dir_all(home.join("Pictures")).unwrap();
    script(
        &bin.join("omacloud"),
        &format!(
            "echo '{{\"ok\":true,\"data\":{{\"set_up\":true,\"folder\":\"{h}\",\"folders\":{{\"synced\":[{{\"name\":\"Pictures\",\"path\":\"{h}/Pictures\"}}]}}}}}}'",
            h = home.display()
        ),
    );
    let out = Command::new(env!("CARGO_BIN_EXE_icloud"))
        .args(["--quiet", "leave", "--dry-run"])
        .env_clear()
        .env("HOME", &home)
        .env("PATH", &bin)
        .env("ICLOUD_NOTES_APP", bin.join("icloud-notes-app"))
        .env("ICLOUD_PHOTOS_APP", bin.join("icloud-photos-app"))
        .env("ICLOUD_REMINDERS_APP", bin.join("icloud-reminders-app"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let state = |app: &str| {
        v["apps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["app"] == app)
            .map(|a| a["state"].as_str().unwrap().to_owned())
            .unwrap()
    };
    assert_eq!(state("notes"), "not_used");
    assert_eq!(state("reminders"), "not_installed");
    // iCloud Drive's commands are all in `icloud`: no ~/iCloud Drive, nothing to leave.
    assert_eq!(state("drive"), "not_used");
    assert_eq!(state("photos"), "ready");
    let photos = v["apps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["app"] == "photos")
        .unwrap();
    assert_eq!(photos["folder"], home.join("Pictures").to_str().unwrap());
    assert_eq!(photos["name"], "Photos");
}
