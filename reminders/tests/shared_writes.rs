//! Writes to a list someone else shared with the account, by the library
//! against the fake CloudKit server (examples/fake_reminders.rs): the window
//! is what makes them, and no command does. One test, since
//! `icloud-session`'s mock mode is set by the process's environment.

#[path = "../examples/fake_reminders.rs"]
#[allow(dead_code)] // The command line's tests use the rest.
mod fake;

use std::net::TcpListener;
use std::sync::Arc;

use icloud_reminders::cloudkit::{Error, SessionTransport};
use icloud_reminders::model::{Change, ListChange};
use icloud_reminders::service::Service;
use icloud_reminders::store::Store;
use icloud_session::time::now_ms;
use serde_json::Value;

fn share(state: &fake::State, owner: &str, list: &str, name: &str, reminder: &str) {
    state.shared_with_me(
        owner,
        vec![
            fake::list(&format!("List/{list}"), name, &[reminder], "#FF2D55"),
            fake::reminder(reminder, &format!("List/{list}"), "Bread", "", None, now_ms()),
        ],
    );
}

#[test]
fn reminders_in_a_list_someone_shared_are_written_to_its_owner_s_zone() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let state = Arc::new(fake::State::seeded(now_ms(), 0));
    let s = state.clone();
    std::thread::spawn(move || fake::serve_with(listener, s));
    // SAFETY: the only test of this binary, before any other thread of it
    // reads the environment.
    unsafe {
        std::env::set_var("ICLOUD_SESSION_MOCK", "1");
        std::env::set_var("ICLOUD_SESSION_MOCK_URL", &base);
    }
    share(&state, "_OWNER", "FAMILY", "Family", "REM-BREAD");
    share(&state, "_VIEWER", "LOOK", "Look", "REM-LOOK");
    state.view_only("_VIEWER");

    let dir = tempfile::tempdir().unwrap();
    let t = SessionTransport::default();
    let svc = Service::new(&t, Store::new(dir.path().to_path_buf()));
    svc.sync(false).unwrap();
    let own_writes = || state.requests().iter().filter(|r| r["op"] == "records/modify").count();
    let shared_writes = || -> Vec<Value> {
        let all = state.requests();
        all.iter()
            .filter(|r| r["op"] == "shared/records/modify")
            .map(|r| r["body"]["zoneID"].clone())
            .collect()
    };

    // Completed: in their zone, and in the cache as theirs still.
    let bread = svc.cache().unwrap().reminders["Reminder/REM-BREAD"].clone();
    let done = svc.update(&bread, &[Change::Completed(true)]).unwrap().value.unwrap();
    assert!(done.completed);
    assert_eq!(done.owner.as_deref(), Some("_OWNER"));
    let stored = state.shared_record("_OWNER", "Reminder/REM-BREAD").unwrap();
    assert_eq!(stored["fields"]["Completed"]["value"], 1, "{stored}");
    let cached = svc.cache().unwrap().reminders["Reminder/REM-BREAD"].clone();
    assert!(cached.completed && cached.owner.as_deref() == Some("_OWNER"));

    // Added: to their list, in their zone.
    let milk = svc.add("List/FAMILY", "Milk", "", None).unwrap().value;
    assert_eq!(milk.owner.as_deref(), Some("_OWNER"));
    assert!(state.shared_record("_OWNER", &milk.id).is_some());
    assert!(state.record(&milk.id).is_none(), "not in the account's own zone");

    // Changed elsewhere since it was read (CONFLICT): written over the
    // fresh copy, read from their zone.
    let renamed = svc
        .update(&bread, &[Change::Title("Rye".into())])
        .unwrap()
        .value
        .unwrap();
    assert_eq!(renamed.title, "Rye");
    assert!(renamed.completed, "what the stale copy did not have is kept");

    // Deleted.
    assert!(svc.update(&renamed, &[Change::Deleted]).unwrap().value.is_none());

    // Every one of those went to the owner's zone, none to the account's.
    let zones = shared_writes();
    assert!(zones.len() >= 4, "{zones:?}");
    assert!(
        zones
            .iter()
            .all(|z| z["zoneName"] == "Reminders" && z["ownerRecordName"] == "_OWNER"),
        "{zones:?}"
    );
    assert_eq!(own_writes(), 0);

    // A later sync keeps what was written, as theirs.
    svc.sync(false).unwrap();
    let cache = svc.cache().unwrap();
    assert_eq!(cache.reminders[&milk.id].owner.as_deref(), Some("_OWNER"));
    assert!(!cache.reminders.contains_key("Reminder/REM-BREAD"));

    // Shared view-only: CloudKit refuses, and the error says whose it is.
    let look = cache.reminders["Reminder/REM-LOOK"].clone();
    let read_only = |e: Error| matches!(e, Error::ReadOnly(_));
    assert!(read_only(svc.update(&look, &[Change::Completed(true)]).unwrap_err()));
    assert!(read_only(svc.add("List/LOOK", "Eggs", "", None).unwrap_err()));
    let theirs = state.shared_record("_VIEWER", "Reminder/REM-LOOK").unwrap();
    assert_eq!(theirs["fields"]["Completed"]["value"], 0, "{theirs}");

    // Their list is theirs to rename or delete: nothing is sent.
    let sent = shared_writes().len();
    let family = cache.list("List/FAMILY").unwrap().clone();
    assert!(read_only(
        svc.update_list(&family, &ListChange::Name("Kin".into())).unwrap_err()
    ));
    assert!(read_only(svc.update_list(&family, &ListChange::Deleted).unwrap_err()));
    assert_eq!(shared_writes().len(), sent);
}
