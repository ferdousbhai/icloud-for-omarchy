//! The keyring client against a fake Secret Service (`org.freedesktop.secrets`)
//! on a private dbus-daemon: the plain session, a default collection made
//! behind a prompt, locked collections and items unlocked behind prompts, a
//! dismissed prompt, replacing and deleting items. Nothing touches the real
//! session bus or keyring. One test, because it sets process environment.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use icloud_session::dbus::{Connection, PROPS_IFACE, REQUEST_NAME_DO_NOT_QUEUE, ReplyHandle, Value, WireMessage};
use icloud_session::temp;
use icloud_sessiond::secrets::{self, Kind};

const ROOT: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";

#[derive(Debug, Clone)]
struct FakeItem {
    path: String,
    collection: String,
    label: String,
    attributes: HashMap<String, String>,
    secret: Vec<u8>,
    content_type: String,
    locked: bool,
}

/// What a prompt does once the user answers.
enum Action {
    MakeCollection(String),
    Unlock(Vec<String>),
}

#[derive(Default)]
struct Store {
    /// The `default` alias.
    default: Option<String>,
    /// path → (label, locked)
    collections: HashMap<String, (String, bool)>,
    items: Vec<FakeItem>,
    sessions: Vec<String>,
    prompts: usize,
    prompt_actions: HashMap<String, Action>,
    /// The next prompt is dismissed.
    dismiss: bool,
    next: usize,
}

type Shared = Arc<Mutex<Store>>;

fn new_prompt(st: &mut Store, action: Action) -> String {
    st.next += 1;
    let p = format!("{ROOT}/prompt/p{}", st.next);
    st.prompt_actions.insert(p.clone(), action);
    p
}

fn dispatch_fake_secret_service(store: &Shared, reply: ReplyHandle, msg: WireMessage) {
    let path = msg.path.as_deref().unwrap_or_default().to_string();
    let iface = msg.interface.as_deref().unwrap_or_default();
    let member = msg.member.as_deref().unwrap_or_default();
    let args = msg.decode_body().unwrap_or_default();

    if iface == PROPS_IFACE && member == "Get" {
        let req_iface = args.first().and_then(Value::as_str).unwrap_or_default();
        let prop = args.get(1).and_then(Value::as_str).unwrap_or_default();
        let st = store.lock().unwrap();
        match (req_iface, prop) {
            (SERVICE, "Collections") => {
                let mut all: Vec<String> = st.collections.keys().cloned().collect();
                all.sort();
                reply.send_reply(&msg, &[Value::variant(Value::object_path_array(&all))]);
            }
            (COLLECTION, "Locked") => {
                let locked = st.collections.get(&path).is_some_and(|c| c.1);
                reply.send_reply(&msg, &[Value::variant(Value::Bool(locked))]);
            }
            (ITEM, "Locked") => {
                let locked = st.items.iter().find(|i| i.path == path).is_some_and(|i| i.locked);
                reply.send_reply(&msg, &[Value::variant(Value::Bool(locked))]);
            }
            _ => reply.send_error(&msg, "org.freedesktop.DBus.Error.UnknownProperty", prop),
        }
        return;
    }

    match (iface, member) {
        (SERVICE, "OpenSession") => {
            let algorithm = args.first().and_then(Value::as_str).unwrap_or_default();
            if algorithm != "plain" {
                reply.send_error(&msg, "org.freedesktop.DBus.Error.NotSupported", algorithm);
                return;
            }
            let mut st = store.lock().unwrap();
            let p = format!("{ROOT}/session/s{}", st.sessions.len() + 1);
            st.sessions.push(p.clone());
            reply.send_reply(&msg, &[Value::variant(Value::Str(String::new())), Value::ObjectPath(p)]);
        }
        (SERVICE, "ReadAlias") => {
            let name = args.first().and_then(Value::as_str).unwrap_or_default();
            let st = store.lock().unwrap();
            let p = match (name, &st.default) {
                ("default", Some(p)) => p.clone(),
                _ => "/".to_string(),
            };
            reply.send_reply(&msg, &[Value::ObjectPath(p)]);
        }
        (SERVICE, "CreateCollection") => {
            let props = args[0].to_variant_map().unwrap();
            let alias = args[1].as_str().unwrap();
            assert_eq!(alias, "default");
            let label = props["org.freedesktop.Secret.Collection.Label"]
                .as_str()
                .unwrap()
                .to_string();
            let p = format!("{ROOT}/collection/made");
            let prompt = {
                let mut st = store.lock().unwrap();
                st.collections.insert(p.clone(), (label, true));
                new_prompt(&mut st, Action::MakeCollection(p))
            };
            reply.send_reply(&msg, &[Value::ObjectPath("/".into()), Value::ObjectPath(prompt)]);
        }
        (SERVICE, "Unlock") => {
            let paths = args[0].to_string_vec().unwrap();
            let prompt = {
                let mut st = store.lock().unwrap();
                new_prompt(&mut st, Action::Unlock(paths))
            };
            reply.send_reply(&msg, &[Value::object_path_array(&[]), Value::ObjectPath(prompt)]);
        }
        (PROMPT, "Prompt") => {
            let (dismissed, result) = {
                let mut st = store.lock().unwrap();
                st.prompts += 1;
                let action = st.prompt_actions.remove(&path);
                if std::mem::take(&mut st.dismiss) {
                    (true, Value::Str(String::new()))
                } else {
                    match action {
                        Some(Action::MakeCollection(p)) => {
                            st.collections.get_mut(&p).unwrap().1 = false;
                            st.default = Some(p.clone());
                            (false, Value::ObjectPath(p))
                        }
                        Some(Action::Unlock(paths)) => {
                            for p in &paths {
                                if let Some(c) = st.collections.get_mut(p) {
                                    c.1 = false;
                                }
                                for i in st.items.iter_mut().filter(|i| &i.path == p) {
                                    i.locked = false;
                                }
                            }
                            (false, Value::object_path_array(&paths))
                        }
                        None => (false, Value::Str(String::new())),
                    }
                }
            };
            reply.emit_signal(
                None,
                &path,
                PROMPT,
                "Completed",
                &[Value::Bool(dismissed), Value::variant(result)],
            );
            reply.send_reply(&msg, &[]);
        }
        (COLLECTION, "SearchItems") => {
            let attributes = args[0].to_string_map().unwrap();
            let st = store.lock().unwrap();
            let items: Vec<String> = if st.collections.get(&path).is_some_and(|c| c.1) {
                Vec::new()
            } else {
                st.items
                    .iter()
                    .filter(|i| i.collection == path && attributes.iter().all(|(k, v)| i.attributes.get(k) == Some(v)))
                    .map(|i| i.path.clone())
                    .collect()
            };
            reply.send_reply(&msg, &[Value::object_path_array(&items)]);
        }
        (COLLECTION, "CreateItem") => {
            let props = args[0].to_variant_map().unwrap();
            let label = props["org.freedesktop.Secret.Item.Label"].as_str().unwrap().to_string();
            let attributes = props["org.freedesktop.Secret.Item.Attributes"].to_string_map().unwrap();
            let secret = args[1].as_struct().unwrap();
            let session = secret[0].as_str().unwrap();
            let parameters = secret[1].as_bytes().unwrap();
            let value = secret[2].as_bytes().unwrap().to_vec();
            let content_type = secret[3].as_str().unwrap().to_string();
            let replace = args[2].as_bool().unwrap();
            let mut st = store.lock().unwrap();
            if st.collections[&path].1 {
                reply.send_error(&msg, "org.freedesktop.Secret.Error.Failed", "collection is locked");
                return;
            }
            if !st.sessions.iter().any(|s| s == session) {
                reply.send_error(
                    &msg,
                    "org.freedesktop.Secret.Error.NoSession",
                    "The session wrapping the secret does not exist",
                );
                return;
            }
            assert!(parameters.is_empty(), "plain: no parameters");
            if replace
                && let Some(i) = st
                    .items
                    .iter_mut()
                    .find(|i| i.collection == path && i.attributes == attributes)
            {
                i.label = label;
                i.secret = value;
                i.content_type = content_type;
                let existing = i.path.clone();
                reply.send_reply(&msg, &[Value::ObjectPath(existing), Value::ObjectPath("/".into())]);
                return;
            }
            st.next += 1;
            let p = format!("{path}/i{}", st.next);
            st.items.push(FakeItem {
                path: p.clone(),
                collection: path,
                label,
                attributes,
                secret: value,
                content_type,
                locked: false,
            });
            reply.send_reply(&msg, &[Value::ObjectPath(p), Value::ObjectPath("/".into())]);
        }
        (ITEM, "GetSecret") => {
            let session = args[0].as_str().unwrap().to_string();
            let st = store.lock().unwrap();
            if !st.sessions.iter().any(|s| s == &session) {
                reply.send_error(
                    &msg,
                    "org.freedesktop.Secret.Error.NoSession",
                    "The session wrapping the secret does not exist",
                );
                return;
            }
            let item = st.items.iter().find(|i| i.path == path).unwrap();
            if item.locked {
                reply.send_error(&msg, "org.freedesktop.Secret.Error.AccessDenied", "item is locked");
                return;
            }
            let secret = Value::Struct(vec![
                Value::ObjectPath(session),
                Value::Bytes(vec![]),
                Value::Bytes(item.secret.clone()),
                Value::Str(item.content_type.clone()),
            ]);
            reply.send_reply(&msg, &[secret]);
        }
        (ITEM, "Delete") => {
            store.lock().unwrap().items.retain(|i| i.path != path);
            reply.send_reply(&msg, &[Value::ObjectPath("/".into())]);
        }
        _ => reply.send_error(&msg, "org.freedesktop.DBus.Error.UnknownMethod", member),
    }
}

struct Bus(Child);

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn private_bus(dir: &std::path::Path) -> (Bus, String) {
    std::fs::write(
        dir.join("bus.conf"),
        r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#,
    )
    .unwrap();
    let mut child = Command::new("dbus-daemon")
        .arg(format!("--config-file={}", dir.join("bus.conf").display()))
        .args(["--nofork", "--print-address=1"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("dbus-daemon runs");
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    (Bus(child), line.trim().to_string())
}

#[test]
fn keyring_speaks_the_secret_service() {
    let dir = temp::tempdir().unwrap();
    let (_bus, address) = private_bus(dir.path());
    let store: Shared = Arc::default();
    // Another application's collection, with an item of ours (an older
    // install's) and one of someone else's.
    let other = format!("{ROOT}/collection/other");
    {
        let mut st = store.lock().unwrap();
        st.collections.insert(other.clone(), ("Other".into(), false));
        for (n, app) in [(1, "icloud-session"), (2, "something-else")] {
            st.items.push(FakeItem {
                path: format!("{other}/o{n}"),
                collection: other.clone(),
                label: "old".into(),
                attributes: HashMap::from([("application".into(), app.into())]),
                secret: b"x".to_vec(),
                content_type: "text/plain".into(),
                locked: true,
            });
        }
    }
    let service = Connection::connect_address(address.as_str()).unwrap();
    let store_handler = store.clone();
    service.set_handler(move |reply, msg| dispatch_fake_secret_service(&store_handler, reply, msg));
    service
        .request_name("org.freedesktop.secrets", REQUEST_NAME_DO_NOT_QUEUE)
        .unwrap();
    let _service = service;
    // SAFETY: the only test in this binary; set before any thread reads it.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &address) };

    let keyring = secrets::keyring();
    let st = || store.lock().unwrap();

    // No default collection: one is made (behind a prompt), labelled Default.
    assert!(!keyring.contains("someone@example.com").unwrap());
    let made = st().default.clone().expect("a default collection");
    assert_eq!(st().collections[&made], ("Default".to_string(), false));
    assert_eq!(st().prompts, 1);

    // A locked collection is unlocked before an item is made in it.
    st().collections.get_mut(&made).unwrap().1 = true;
    keyring.set("someone@example.com", "hunter2").unwrap();
    assert_eq!(st().prompts, 2);
    let ours: Vec<FakeItem> = st().items.iter().filter(|i| i.collection == made).cloned().collect();
    assert_eq!(ours.len(), 1);
    assert_eq!(ours[0].label, "iCloud (icloud-session): someone@example.com");
    assert_eq!(
        ours[0].attributes,
        HashMap::from([
            ("application".to_string(), "icloud-session".to_string()),
            ("apple-id".to_string(), "someone@example.com".to_string()),
        ])
    );
    // Stored base64: GNOME Keyring's unencrypted file mangles backslashes.
    assert_eq!(ours[0].secret, b"base64:aHVudGVyMg==");
    assert_eq!(ours[0].content_type, "text/plain");

    assert!(keyring.contains("someone@example.com").unwrap());
    assert!(!keyring.contains("other@example.com").unwrap());
    assert_eq!(
        keyring
            .get("someone@example.com")
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some("hunter2")
    );
    assert_eq!(keyring.get("other@example.com").unwrap(), None);

    // A locked item is unlocked before its secret is read.
    st().items.iter_mut().find(|i| i.collection == made).unwrap().locked = true;
    assert_eq!(
        keyring
            .get("someone@example.com")
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some("hunter2")
    );
    assert_eq!(st().prompts, 3);

    // Storing again replaces the item.
    keyring.set("someone@example.com", "correct horse").unwrap();
    assert_eq!(st().items.iter().filter(|i| i.collection == made).count(), 1);
    assert_eq!(
        keyring
            .get("someone@example.com")
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some("correct horse")
    );

    // A password stored by icloud-session 0.6, unencoded, reads as it is.
    st().items.iter_mut().find(|i| i.collection == made).unwrap().secret = b"legacy".to_vec();
    assert_eq!(
        keyring
            .get("someone@example.com")
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some("legacy")
    );
    keyring.set("someone@example.com", "correct horse").unwrap();

    // One connection, one session, however many calls.
    assert_eq!(st().sessions.len(), 1);

    // A dismissed prompt is an error, and nothing is stored.
    st().collections.get_mut(&made).unwrap().1 = true;
    st().dismiss = true;
    let err = keyring.set("other@example.com", "nope").unwrap_err();
    assert!(err.contains("dismissed"), "{err}");
    assert!(!st().items.iter().any(|i| i.secret == b"nope"));
    st().collections.get_mut(&made).unwrap().1 = false;

    // The session's jars: their own item, replaced in place.
    assert_eq!(keyring.get_item(Kind::Session).unwrap(), None);
    keyring
        .set_item(Kind::Session, "someone@example.com", r#"{"v":1}"#)
        .unwrap();
    keyring
        .set_item(Kind::Session, "someone@example.com", r#"{"v":2}"#)
        .unwrap();
    let sessions: Vec<FakeItem> = st()
        .items
        .iter()
        .filter(|i| i.attributes.get("kind").map(String::as_str) == Some("session"))
        .cloned()
        .collect();
    assert_eq!(sessions.len(), 1);
    assert_eq!(
        sessions[0].label,
        "iCloud session (icloud-session): someone@example.com"
    );
    assert_eq!(
        keyring.get_item(Kind::Session).unwrap().as_deref().map(String::as_str),
        Some(r#"{"v":2}"#)
    );
    assert_eq!(
        keyring
            .get("someone@example.com")
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some("correct horse"),
        "the password is not the session"
    );

    // What the keyring's file would mangle is stored without a backslash
    // or a newline, and read back exactly.
    let awkward = "{\"a\":\"q\\\"x\\\\y\"}\nend";
    keyring.set_item(Kind::Session, "someone@example.com", awkward).unwrap();
    let stored = st()
        .items
        .iter()
        .find(|i| i.attributes.get("kind").map(String::as_str) == Some("session"))
        .unwrap()
        .secret
        .clone();
    assert!(!stored.contains(&b'\\') && !stored.contains(&b'\n'), "{stored:?}");
    assert_eq!(
        keyring.get_item(Kind::Session).unwrap().as_deref().map(String::as_str),
        Some(awkward)
    );

    // The device trust: its own item too, never taken for the session or
    // a password.
    assert_eq!(keyring.get_item(Kind::Trust).unwrap(), None);
    keyring
        .set_item(Kind::Trust, "someone@example.com", r#"[{"name":"DES1"}]"#)
        .unwrap();
    keyring
        .set_item(Kind::Trust, "someone@example.com", r#"[{"name":"DES2"}]"#)
        .unwrap();
    let trusts: Vec<FakeItem> = st()
        .items
        .iter()
        .filter(|i| i.attributes.get("kind").map(String::as_str) == Some("trust"))
        .cloned()
        .collect();
    assert_eq!(trusts.len(), 1);
    assert_eq!(
        trusts[0].label,
        "iCloud device trust (icloud-session): someone@example.com"
    );
    assert_eq!(
        keyring.get_item(Kind::Trust).unwrap().as_deref().map(String::as_str),
        Some(r#"[{"name":"DES2"}]"#)
    );
    assert_eq!(
        keyring.get_item(Kind::Session).unwrap().as_deref().map(String::as_str),
        Some(awkward)
    );

    // Forgetting passwords removes every other icloud-session item in every
    // collection, and nobody else's, but not the session or the trust.
    assert_eq!(keyring.forget_passwords().unwrap(), 2);
    let mut left: Vec<String> = st().items.iter().map(|i| i.attributes["application"].clone()).collect();
    left.sort();
    assert_eq!(left, ["icloud-session", "icloud-session", "something-else"]);
    assert!(!keyring.contains("someone@example.com").unwrap());
    assert!(keyring.get_item(Kind::Session).unwrap().is_some());
    assert!(keyring.get_item(Kind::Trust).unwrap().is_some());
    keyring.remove_item(Kind::Trust).unwrap();
    assert_eq!(keyring.get_item(Kind::Trust).unwrap(), None);
    // The error above dropped the session; the next call opened another.
    assert_eq!(st().sessions.len(), 2);

    // A stale Secret Service session (e.g. keyring daemon restarted) is
    // reopened and retried transparently on both writes and reads.
    st().sessions.clear();
    keyring
        .set_item(Kind::Session, "someone@example.com", "after-restart")
        .unwrap();
    assert_eq!(st().sessions.len(), 1);
    st().sessions.clear();
    assert_eq!(
        keyring.get_item(Kind::Session).unwrap().as_deref().map(String::as_str),
        Some("after-restart")
    );
    assert_eq!(st().sessions.len(), 1);

    // A locked collection is unlocked before it is searched: never "no
    // session" for want of seeing it, and an error if it stays locked.
    st().collections.get_mut(&made).unwrap().1 = true;
    let prompts = st().prompts;
    assert!(keyring.get_item(Kind::Session).unwrap().is_some());
    assert_eq!(st().prompts, prompts + 1);
    st().collections.get_mut(&made).unwrap().1 = true;
    st().dismiss = true;
    assert!(keyring.get_item(Kind::Session).unwrap_err().contains("dismissed"));
    st().collections.get_mut(&made).unwrap().1 = true;
    st().dismiss = true;
    assert!(keyring.remove_item(Kind::Session).unwrap_err().contains("dismissed"));
    assert!(keyring.get_item(Kind::Session).unwrap().is_some());

    keyring.remove_item(Kind::Session).unwrap();
    assert_eq!(keyring.get_item(Kind::Session).unwrap(), None);
    let left: Vec<String> = st().items.iter().map(|i| i.attributes["application"].clone()).collect();
    assert_eq!(left, ["something-else"]);
}
