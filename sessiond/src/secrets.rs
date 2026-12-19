//! The daemon's secrets, in the Secret Service (GNOME Keyring) and nowhere
//! else; only the daemon reads or writes them. Every kind of item is in
//! the default collection:
//!
//! - The session: the signed-in account's cookie jars (the main one and
//!   Find My's), as JSON. Attributes `application=icloud-session`,
//!   `kind=session`; one at a time, labelled `iCloud session
//!   (icloud-session): <apple id>`.
//! - The device trust: the cookies "Trust this browser" leaves (see
//!   [`crate::cookies::is_trust_cookie`]), as JSON, given to the next
//!   sign-in window so it can skip 2FA. Attributes
//!   `application=icloud-session`, `kind=trust`; one at a time, labelled
//!   `iCloud device trust (icloud-session): <apple id>`. Kept when Apple
//!   ends the session, removed by a sign-out.
//! - The Apple ID password for automatic Find My re-authorization, only
//!   if the user stores it. Attributes `application=icloud-session`,
//!   `apple-id=<apple id>` (no `kind`: as items stored before sessions
//!   moved here have it), labelled `iCloud (icloud-session): <apple id>`.
//!
//! All are stored base64-encoded (see [`ENCODED`]).
//!
//! `ICLOUD_SESSION_TEST_SECRET_FILE` swaps the keyring for a JSON file, for
//! the tests only: they run on a private bus with no Secret Service, and
//! must never reach the real one.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use icloud_session::base64;
use icloud_session::dbus::{self, Connection, DbusError, PROPS_IFACE, Value};
use zeroize::Zeroizing;

const APPLICATION: &str = "icloud-session";

/// The daemon's own items: one of each at a time, told apart by the
/// `kind` attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The signed-in account's cookie jars.
    Session,
    /// The device-trust cookies.
    Trust,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Session => "session",
            Kind::Trust => "trust",
        }
    }

    fn attributes(self) -> HashMap<&'static str, String> {
        HashMap::from([
            ("application", APPLICATION.to_string()),
            ("kind", self.name().to_string()),
        ])
    }

    fn label(self, apple_id: &str) -> String {
        match self {
            Kind::Session => format!("iCloud session (icloud-session): {apple_id}"),
            Kind::Trust => format!("iCloud device trust (icloud-session): {apple_id}"),
        }
    }
}

pub type Password = Zeroizing<String>;

pub trait SecretStore: Send + Sync {
    /// The password stored for `apple_id`.
    fn get(&self, apple_id: &str) -> Result<Option<Password>, String>;
    /// Whether one is stored for `apple_id` (no secret read, no unlock).
    fn contains(&self, apple_id: &str) -> Result<bool, String>;
    /// Stores (or replaces) the password for `apple_id`.
    fn set(&self, apple_id: &str, password: &str) -> Result<(), String>;
    /// Removes every stored password (every icloud-session item but the
    /// session and the device trust); returns how many.
    fn forget_passwords(&self) -> Result<usize, String>;
    /// The item of `kind` (JSON), as stored.
    fn get_item(&self, kind: Kind) -> Result<Option<Zeroizing<String>>, String>;
    /// Stores (or replaces) the item of `kind`, labelled with `apple_id`.
    fn set_item(&self, kind: Kind, apple_id: &str, secret: &str) -> Result<(), String>;
    /// Removes the item of `kind`.
    fn remove_item(&self, kind: Kind) -> Result<(), String>;
}

pub fn label(apple_id: &str) -> String {
    format!("iCloud (icloud-session): {apple_id}")
}

fn attributes(apple_id: &str) -> HashMap<&'static str, String> {
    HashMap::from([
        ("application", APPLICATION.to_string()),
        ("apple-id", apple_id.to_string()),
    ])
}

/// Every item of ours, whatever its kind.
fn ours() -> HashMap<&'static str, String> {
    HashMap::from([("application", APPLICATION.to_string())])
}

/// What removing the passwords leaves: our items that are not passwords.
fn not_passwords() -> [HashMap<&'static str, String>; 2] {
    [Kind::Session.attributes(), Kind::Trust.attributes()]
}

/// The keyring, or the test file when `ICLOUD_SESSION_TEST_SECRET_FILE` is set.
pub fn from_env() -> Box<dyn SecretStore> {
    let store: Box<dyn SecretStore> =
        match std::env::var_os("ICLOUD_SESSION_TEST_SECRET_FILE").filter(|v| !v.is_empty()) {
            Some(path) => Box::new(TestFile(path.into())),
            None => keyring(),
        };
    #[cfg(debug_assertions)]
    let store = Box::new(CrashPoints(store));
    store
}

/// The Secret Service, whatever `ICLOUD_SESSION_TEST_SECRET_FILE` says
/// (the keyring tests run their own fake Secret Service).
pub fn keyring() -> Box<dyn SecretStore> {
    Box::new(Keyring::default())
}

// ------------------------------------------------------------ keyring

const BUS_NAME: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";
/// The alias of the collection items are kept in (GNOME Keyring's "login").
const DEFAULT_ALIAS: &str = "default";
/// The label of the collection made when there is no default one.
const DEFAULT_LABEL: &str = "Default";
const CONTENT_TYPE: &str = "text/plain";
/// The mark of a stored value that is base64: what follows it decodes to
/// the secret. GNOME Keyring's unencrypted keyring file (Omarchy's, with
/// no password) writes a secret unescaped but reads it back unescaping,
/// so `\"` in the session's JSON loaded as an empty secret, `\\` as `\`,
/// and a newline broke the file
/// (<https://gitlab.gnome.org/GNOME/gnome-keyring/-/issues/158>); base64
/// has none of them. A value without the mark is read as it is: a
/// password stored by icloud-session 0.6, rewritten marked when next set.
const ENCODED: &str = "base64:";

/// What is stored for `secret`.
fn encode(secret: &str) -> Zeroizing<Vec<u8>> {
    let mut value = Zeroizing::new(ENCODED.as_bytes().to_vec());
    value.extend_from_slice(Zeroizing::new(base64::encode(secret)).as_bytes());
    value
}

/// The secret a stored value holds. A marked value that does not decode
/// is returned as stored, to be found damaged by whoever reads it.
fn decode(value: Zeroizing<Vec<u8>>) -> Zeroizing<Vec<u8>> {
    match value.strip_prefix(ENCODED.as_bytes()).map(base64::decode) {
        Some(Ok(secret)) => Zeroizing::new(secret),
        _ => value,
    }
}

/// The Secret Service (`org.freedesktop.secrets`, GNOME Keyring) on the
/// session bus, spoken to directly: one bus connection and one "plain"
/// session (the secret crosses only the local session bus, as every other
/// call's arguments do), opened on first use and kept. An error drops them,
/// so the next call starts afresh (the keyring may have restarted).
#[derive(Default)]
struct Keyring {
    open: Mutex<Option<Open>>,
}

#[derive(Clone)]
struct Open {
    bus: Connection,
    session: String,
}

fn failure(msg: &str) -> DbusError {
    DbusError::Failure(msg.into())
}

/// Whether `err` means a cached Secret Service session or bus connection went
/// stale (e.g. `gnome-keyring-daemon` restarted) and reopening once may help.
/// Never true for user-dismissed prompts or access errors.
fn is_stale_session(err: &DbusError) -> bool {
    match err {
        DbusError::MethodError { name, .. } => matches!(
            name.as_str(),
            "org.freedesktop.Secret.Error.NoSession"
                | "org.freedesktop.DBus.Error.UnknownObject"
                | "org.freedesktop.DBus.Error.Disconnected"
                | "org.freedesktop.DBus.Error.NameHasNoOwner"
                | "org.freedesktop.DBus.Error.ServiceUnknown"
        ),
        DbusError::Io(_) | DbusError::Disconnected => true,
        _ => false,
    }
}

impl Keyring {
    /// Runs `f` on the open connection and session, opening them first if
    /// need be. Not under the lock: a call waiting on a prompt holds up no
    /// other. If a cached session went stale (the keyring restarted), drops
    /// it, opens a fresh one, and retries once.
    fn run<T>(&self, f: impl Fn(&Open) -> dbus::Result<T>) -> Result<T, String> {
        let error = |e: DbusError| format!("Secret Service: {e}");
        let (open, was_cached) = {
            let mut slot = self.open.lock().unwrap_or_else(|e| e.into_inner());
            match &*slot {
                Some(open) => (open.clone(), true),
                None => (slot.insert(Open::new().map_err(error)?).clone(), false),
            }
        };
        let drop_if_same = |open: &Open| {
            let mut slot = self.open.lock().unwrap_or_else(|e| e.into_inner());
            if slot.as_ref().is_some_and(|o| o.session == open.session) {
                *slot = None;
            }
        };
        match f(&open) {
            Ok(v) => Ok(v),
            Err(e) if was_cached && is_stale_session(&e) => {
                drop_if_same(&open);
                let fresh = {
                    let mut slot = self.open.lock().unwrap_or_else(|e| e.into_inner());
                    slot.insert(Open::new().map_err(error)?).clone()
                };
                f(&fresh).map_err(|e| {
                    drop_if_same(&fresh);
                    error(e)
                })
            }
            Err(e) => {
                drop_if_same(&open);
                Err(error(e))
            }
        }
    }
}

fn attrs_val(attributes: &HashMap<&str, String>) -> Value {
    Value::Dict {
        key_sig: "s".into(),
        val_sig: "s".into(),
        entries: attributes
            .iter()
            .map(|(k, v)| (Value::Str((*k).to_string()), Value::Str(v.clone())))
            .collect(),
    }
}

impl Open {
    fn new() -> dbus::Result<Open> {
        let bus = Connection::session()?;
        let reply = bus.call_method(
            Some(BUS_NAME),
            SERVICE_PATH,
            Some(SERVICE),
            "OpenSession",
            &[Value::Str("plain".into()), Value::variant(Value::Str(String::new()))],
        )?;
        let session = reply
            .get(1)
            .and_then(Value::as_str)
            .ok_or_else(|| failure("OpenSession returned no session path"))?
            .to_string();
        Ok(Open { bus, session })
    }

    fn call(&self, path: &str, interface: &str, method: &str, args: &[Value]) -> dbus::Result<Vec<Value>> {
        self.bus
            .call_method(Some(BUS_NAME), path, Some(interface), method, args)
    }

    fn locked(&self, path: &str, interface: &str) -> dbus::Result<bool> {
        let reply = self.call(
            path,
            PROPS_IFACE,
            "Get",
            &[Value::Str(interface.to_string()), Value::Str("Locked".into())],
        )?;
        reply
            .first()
            .and_then(Value::as_bool)
            .ok_or_else(|| failure("Locked property not a bool"))
    }

    /// Runs the prompt at `path` ("/": none) and waits for its `Completed`:
    /// its result, or an error if the user dismissed it.
    fn prompt(&self, path: &str) -> dbus::Result<Option<Value>> {
        if path == "/" {
            return Ok(None);
        }
        let target_path = path.to_string();
        let rule =
            format!("type='signal',sender='{BUS_NAME}',path='{target_path}',interface='{PROMPT}',member='Completed'");
        // Listening before asking: the answer can come at once.
        let sub = self.bus.subscribe(&[rule], move |msg| {
            msg.path.as_deref() == Some(target_path.as_str())
                && msg.interface.as_deref() == Some(PROMPT)
                && msg.member.as_deref() == Some("Completed")
        })?;
        self.call(path, PROMPT, "Prompt", &[Value::Str(String::new())])?;
        let message = sub.recv().ok_or_else(|| failure("the keyring prompt went away"))?;
        let args = message.decode_body()?;
        let dismissed = args
            .first()
            .and_then(Value::as_bool)
            .ok_or_else(|| failure("Completed signal missing dismissed bool"))?;
        let result = args
            .get(1)
            .ok_or_else(|| failure("Completed signal missing result"))?
            .unwrap_variant()
            .clone();
        if dismissed {
            return Err(failure("the keyring prompt was dismissed"));
        }
        Ok(Some(result))
    }

    /// Unlocks `path` (a collection or an item); the keyring may ask.
    fn unlock(&self, path: &str) -> dbus::Result<()> {
        let reply = self.call(
            SERVICE_PATH,
            SERVICE,
            "Unlock",
            &[Value::object_path_array(&[path.to_string()])],
        )?;
        let prompt = reply
            .get(1)
            .and_then(Value::as_str)
            .ok_or_else(|| failure("Unlock reply missing prompt path"))?;
        self.prompt(prompt)?;
        Ok(())
    }

    /// The collection with the `default` alias, made (labelled `Default`)
    /// if there is none.
    fn default_collection(&self) -> dbus::Result<String> {
        let reply = self.call(SERVICE_PATH, SERVICE, "ReadAlias", &[Value::Str(DEFAULT_ALIAS.into())])?;
        let path = reply
            .first()
            .and_then(Value::as_str)
            .ok_or_else(|| failure("ReadAlias reply missing object path"))?
            .to_string();
        if path != "/" {
            return Ok(path);
        }
        let properties = Value::variant_map([(
            "org.freedesktop.Secret.Collection.Label".to_string(),
            Value::Str(DEFAULT_LABEL.into()),
        )]);
        let reply = self.call(
            SERVICE_PATH,
            SERVICE,
            "CreateCollection",
            &[properties, Value::Str(DEFAULT_ALIAS.into())],
        )?;
        let path = reply
            .first()
            .and_then(Value::as_str)
            .ok_or_else(|| failure("CreateCollection reply missing collection path"))?
            .to_string();
        let prompt = reply
            .get(1)
            .and_then(Value::as_str)
            .ok_or_else(|| failure("CreateCollection reply missing prompt path"))?;
        match self.prompt(prompt)? {
            Some(made) => made
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| failure("CreateCollection prompt did not return object path")),
            None => Ok(path),
        }
    }

    fn search(&self, collection: &str, attributes: &HashMap<&str, String>) -> dbus::Result<Vec<String>> {
        let reply = self.call(collection, COLLECTION, "SearchItems", &[attrs_val(attributes)])?;
        reply
            .first()
            .ok_or_else(|| failure("SearchItems reply missing array"))?
            .to_string_vec()
    }
}

impl Open {
    /// The default collection, unlocked: a locked one's items need not be
    /// searchable (KeePassXC finds none), and "none" would read as "deleted".
    fn unlocked_default(&self) -> dbus::Result<String> {
        let collection = self.default_collection()?;
        if self.locked(&collection, COLLECTION)? {
            self.unlock(&collection)?;
        }
        Ok(collection)
    }

    /// The secret of the first item in the default collection matching
    /// `attributes` that `take` accepts, unlocking them first if need be.
    fn read<T>(
        &self,
        attributes: &HashMap<&str, String>,
        take: impl Fn(&[u8]) -> Option<T>,
    ) -> dbus::Result<Option<T>> {
        for item in self.search(&self.unlocked_default()?, attributes)? {
            if self.locked(&item, ITEM)? {
                // Normally unlocked at login; otherwise the keyring asks.
                self.unlock(&item)?;
            }
            let reply = self.call(&item, ITEM, "GetSecret", &[Value::ObjectPath(self.session.clone())])?;
            let secret = reply
                .first()
                .and_then(Value::as_struct)
                .ok_or_else(|| failure("GetSecret reply missing struct"))?;
            let raw = secret
                .get(2)
                .and_then(Value::as_bytes)
                .ok_or_else(|| failure("GetSecret struct missing value bytes"))?
                .to_vec();
            let value = decode(Zeroizing::new(raw));
            if let Some(taken) = take(&value) {
                return Ok(Some(taken));
            }
        }
        Ok(None)
    }

    /// Stores `secret` in the default collection, replacing the item with
    /// the same attributes.
    fn store(&self, label: String, attributes: HashMap<&str, String>, secret: &str) -> dbus::Result<()> {
        let collection = self.unlocked_default()?;
        let properties = Value::variant_map([
            ("org.freedesktop.Secret.Item.Label".to_string(), Value::Str(label)),
            (
                "org.freedesktop.Secret.Item.Attributes".to_string(),
                attrs_val(&attributes),
            ),
        ]);
        let value = encode(secret);
        let secret_struct = Value::Struct(vec![
            Value::ObjectPath(self.session.clone()),
            Value::Bytes(Vec::new()),
            Value::Bytes(value.to_vec()),
            Value::Str(CONTENT_TYPE.into()),
        ]);
        let reply = self.call(
            &collection,
            COLLECTION,
            "CreateItem",
            &[properties, secret_struct, Value::Bool(true)],
        )?;
        let prompt = reply
            .get(1)
            .and_then(Value::as_str)
            .ok_or_else(|| failure("CreateItem reply missing prompt path"))?;
        self.prompt(prompt)?;
        Ok(())
    }

    /// Deletes, in every collection, the items matching `attributes` but
    /// none of `keep`; returns how many. The default collection, where ours
    /// are stored, is unlocked first, so a removal never reports none for
    /// want of seeing them.
    fn delete(&self, attributes: &HashMap<&str, String>, keep: &[HashMap<&str, String>]) -> dbus::Result<usize> {
        self.unlocked_default()?;
        let mut n = 0;
        let reply = self.call(
            SERVICE_PATH,
            PROPS_IFACE,
            "Get",
            &[Value::Str(SERVICE.into()), Value::Str("Collections".into())],
        )?;
        let collections = reply
            .first()
            .ok_or_else(|| failure("Collections property missing"))?
            .to_string_vec()?;
        for collection in collections {
            let mut kept = Vec::new();
            for keep in keep {
                kept.extend(self.search(&collection, keep)?);
            }
            for item in self.search(&collection, attributes)? {
                if kept.contains(&item) {
                    continue;
                }
                let reply = self.call(&item, ITEM, "Delete", &[])?;
                let prompt = reply
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| failure("Delete reply missing prompt path"))?;
                self.prompt(prompt)?;
                n += 1;
            }
        }
        Ok(n)
    }
}

fn utf8(value: &[u8]) -> Option<Zeroizing<String>> {
    std::str::from_utf8(value).ok().map(|t| Zeroizing::new(t.to_string()))
}

impl SecretStore for Keyring {
    fn get(&self, apple_id: &str) -> Result<Option<Password>, String> {
        self.run(|k| k.read(&attributes(apple_id), utf8))
    }

    fn contains(&self, apple_id: &str) -> Result<bool, String> {
        self.run(|k| Ok(!k.search(&k.default_collection()?, &attributes(apple_id))?.is_empty()))
    }

    fn set(&self, apple_id: &str, password: &str) -> Result<(), String> {
        self.run(|k| k.store(label(apple_id), attributes(apple_id), password))
    }

    fn forget_passwords(&self) -> Result<usize, String> {
        self.run(|k| k.delete(&ours(), &not_passwords()))
    }

    fn get_item(&self, kind: Kind) -> Result<Option<Zeroizing<String>>, String> {
        self.run(|k| match kind {
            // Whatever the item holds: one that is not UTF-8 is a damaged
            // session (not JSON either, so the daemon reports it as such),
            // never "no session".
            Kind::Session => k.read(&kind.attributes(), |v| {
                Some(Zeroizing::new(String::from_utf8_lossy(v).into_owned()))
            }),
            Kind::Trust => k.read(&kind.attributes(), utf8),
        })
    }

    fn set_item(&self, kind: Kind, apple_id: &str, secret: &str) -> Result<(), String> {
        self.run(|k| k.store(kind.label(apple_id), kind.attributes(), secret))
    }

    fn remove_item(&self, kind: Kind) -> Result<(), String> {
        self.run(|k| k.delete(&kind.attributes(), &[]).map(drop))
    }
}

// --------------------------------------------------------------- tests

/// The store, with a [`crate::crash`] point after each change it makes.
#[cfg(debug_assertions)]
struct CrashPoints(Box<dyn SecretStore>);

#[cfg(debug_assertions)]
impl CrashPoints {
    fn after<T>(result: Result<T, String>, op: &str, target: &str) -> Result<T, String> {
        if result.is_ok() {
            crate::crash::point(op, target);
        }
        result
    }
}

#[cfg(debug_assertions)]
impl SecretStore for CrashPoints {
    fn get(&self, apple_id: &str) -> Result<Option<Password>, String> {
        self.0.get(apple_id)
    }

    fn contains(&self, apple_id: &str) -> Result<bool, String> {
        self.0.contains(apple_id)
    }

    fn set(&self, apple_id: &str, password: &str) -> Result<(), String> {
        Self::after(self.0.set(apple_id, password), "set", "password")
    }

    fn forget_passwords(&self) -> Result<usize, String> {
        Self::after(self.0.forget_passwords(), "remove", "password")
    }

    fn get_item(&self, kind: Kind) -> Result<Option<Zeroizing<String>>, String> {
        self.0.get_item(kind)
    }

    fn set_item(&self, kind: Kind, apple_id: &str, secret: &str) -> Result<(), String> {
        Self::after(self.0.set_item(kind, apple_id, secret), "set", kind.name())
    }

    fn remove_item(&self, kind: Kind) -> Result<(), String> {
        Self::after(self.0.remove_item(kind), "remove", kind.name())
    }
}

/// A JSON file standing in for the keyring in the tests:
/// `[{"label", "attributes": {..}, "secret"}]`.
struct TestFile(PathBuf);

#[derive(serde::Serialize, serde::Deserialize)]
struct TestItem {
    label: String,
    attributes: HashMap<String, String>,
    secret: String,
}

impl TestFile {
    fn load(&self) -> Result<Vec<TestItem>, String> {
        match std::fs::read(&self.0) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", self.0.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(format!("{}: {e}", self.0.display())),
        }
    }

    fn save(&self, items: &[TestItem]) -> Result<(), String> {
        crate::files::write_json(&self.0, &items).map_err(|e| format!("{}: {e}", self.0.display()))
    }

    fn has(item: &TestItem, attributes: &HashMap<&str, String>) -> bool {
        attributes.iter().all(|(k, v)| item.attributes.get(*k) == Some(v))
    }

    fn put(&self, label: String, attributes: HashMap<&str, String>, secret: &str) -> Result<(), String> {
        let mut items = self.load()?;
        let attributes: HashMap<String, String> = attributes.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        items.retain(|i| i.attributes != attributes);
        items.push(TestItem {
            label,
            attributes,
            secret: secret.to_string(),
        });
        self.save(&items)
    }

    fn find(&self, attributes: &HashMap<&str, String>) -> Result<Option<Zeroizing<String>>, String> {
        Ok(self
            .load()?
            .into_iter()
            .find(|i| TestFile::has(i, attributes))
            .map(|i| Zeroizing::new(i.secret)))
    }

    fn remove(&self, attributes: &HashMap<&str, String>, keep: &[HashMap<&str, String>]) -> Result<usize, String> {
        let mut items = self.load()?;
        let before = items.len();
        items.retain(|i| !TestFile::has(i, attributes) || keep.iter().any(|k| TestFile::has(i, k)));
        let n = before - items.len();
        self.save(&items)?;
        Ok(n)
    }
}

impl SecretStore for TestFile {
    fn get(&self, apple_id: &str) -> Result<Option<Password>, String> {
        self.find(&attributes(apple_id))
    }

    fn contains(&self, apple_id: &str) -> Result<bool, String> {
        Ok(self.find(&attributes(apple_id))?.is_some())
    }

    fn set(&self, apple_id: &str, password: &str) -> Result<(), String> {
        self.put(label(apple_id), attributes(apple_id), password)
    }

    fn forget_passwords(&self) -> Result<usize, String> {
        self.remove(&ours(), &not_passwords())
    }

    fn get_item(&self, kind: Kind) -> Result<Option<Zeroizing<String>>, String> {
        self.find(&kind.attributes())
    }

    fn set_item(&self, kind: Kind, apple_id: &str, secret: &str) -> Result<(), String> {
        self.put(kind.label(apple_id), kind.attributes(), secret)
    }

    fn remove_item(&self, kind: Kind) -> Result<(), String> {
        self.remove(&kind.attributes(), &[]).map(drop)
    }
}
