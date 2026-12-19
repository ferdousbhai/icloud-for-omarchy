//! The suite's stand-in for icloud-sessiond: the part of its D-Bus interface
//! icloud notes uses (the account's properties, `SignIn`,
//! `ReportSignInRequired`), served from the test process on the test's
//! private bus.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use icloud_session::dbus::{Connection, PROPS_IFACE, REQUEST_NAME_DO_NOT_QUEUE, ReplyHandle, Value, WireMessage};

use crate::world::{APPLE_ID, DSID};

const BUS_NAME: &str = "io.github.ferdousbhai.ICloudSession";
const OBJECT_PATH: &str = "/io/github/ferdousbhai/ICloudSession";

#[derive(Default)]
struct State {
    signed_in: AtomicBool,
    dsid: Mutex<String>,
    /// When the session ends, in seconds since the epoch; 0 for no known end.
    expires_at: AtomicU64,
    /// What `ReportSignInRequired` answers: is the sign-in still good?
    still_signed_in: AtomicBool,
    reports: AtomicUsize,
    sign_ins: AtomicUsize,
}

fn props_of(st: &State) -> Vec<(String, Value)> {
    vec![
        ("SignedIn".into(), Value::Bool(st.signed_in.load(Ordering::SeqCst))),
        ("AppleId".into(), Value::Str(APPLE_ID.to_string())),
        ("Dsid".into(), Value::Str(st.dsid.lock().unwrap().clone())),
        ("ExpiresAt".into(), Value::U64(st.expires_at.load(Ordering::SeqCst))),
        ("SigningIn".into(), Value::Bool(false)),
    ]
}

fn dispatch(st: &State, reply: ReplyHandle, msg: WireMessage) {
    if msg.path.as_deref() != Some(OBJECT_PATH) {
        reply.send_error(&msg, "org.freedesktop.DBus.Error.UnknownObject", "unknown path");
        return;
    }
    let iface = msg.interface.as_deref().unwrap_or_default();
    let member = msg.member.as_deref().unwrap_or_default();
    let args = msg.decode_body().unwrap_or_default();
    if iface == PROPS_IFACE {
        match member {
            "GetAll" => reply.send_reply(&msg, &[Value::variant_map(props_of(st))]),
            "Get" => {
                let prop = args.get(1).and_then(Value::as_str).unwrap_or_default();
                if let Some((_, val)) = props_of(st).into_iter().find(|(k, _)| k == prop) {
                    reply.send_reply(&msg, &[Value::variant(val)]);
                } else {
                    reply.send_error(&msg, "org.freedesktop.DBus.Error.UnknownProperty", prop);
                }
            }
            _ => reply.send_error(&msg, "org.freedesktop.DBus.Error.UnknownMethod", member),
        }
        return;
    }
    match member {
        "SignIn" => {
            st.sign_ins.fetch_add(1, Ordering::SeqCst);
            reply.send_reply(&msg, &[]);
        }
        "ReportSignInRequired" => {
            st.reports.fetch_add(1, Ordering::SeqCst);
            let ok = st.still_signed_in.load(Ordering::SeqCst);
            reply.send_reply(&msg, &[Value::Bool(ok)]);
        }
        _ => reply.send_error(&msg, "org.freedesktop.DBus.Error.UnknownMethod", member),
    }
}

pub struct FakeSession {
    state: Arc<State>,
    /// `None` once stopped: nobody owns the name, as with no daemon installed.
    connection: Option<Connection>,
}

impl FakeSession {
    /// Signed in, on the bus at `address`.
    pub fn start(address: &str) -> FakeSession {
        let state = Arc::new(State::default());
        state.signed_in.store(true, Ordering::SeqCst);
        *state.dsid.lock().unwrap() = DSID.to_string();
        let connection = Connection::connect_address(address).expect("connect to private bus");
        let st = state.clone();
        connection.set_handler(move |reply, msg| dispatch(&st, reply, msg));
        connection
            .request_name(BUS_NAME, REQUEST_NAME_DO_NOT_QUEUE)
            .expect("the fake icloud-session owns its name on the private bus");
        FakeSession {
            state,
            connection: Some(connection),
        }
    }

    /// Leaves the bus: the sign-in is unknown from here on.
    pub fn stop(&mut self) {
        if let Some(conn) = self.connection.take() {
            conn.close();
        }
    }

    pub fn set_signed_in(&self, signed_in: bool) {
        self.state.signed_in.store(signed_in, Ordering::SeqCst);
    }

    pub fn set_dsid(&self, dsid: &str) {
        *self.state.dsid.lock().unwrap() = dsid.to_string();
    }

    /// Sets when the session ends: `seconds` from now (before now, when negative).
    pub fn set_expires_in(&self, seconds: i64) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        self.state
            .expires_at
            .store(now.checked_add_signed(seconds).unwrap(), Ordering::SeqCst);
    }

    /// Makes `ReportSignInRequired` vouch for the sign-in (a retry follows).
    pub fn vouch(&self) {
        self.state.still_signed_in.store(true, Ordering::SeqCst);
    }

    /// How often the binary reported a refused sign-in.
    pub fn reports(&self) -> usize {
        self.state.reports.load(Ordering::SeqCst)
    }

    /// How often the binary asked for the sign-in window.
    pub fn sign_ins(&self) -> usize {
        self.state.sign_ins.load(Ordering::SeqCst)
    }
}
