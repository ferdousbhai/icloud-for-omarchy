//! A fake of iCloud Mail's web services, as icloud.com's Mail app is answered: what `cli/tests/mail.rs` runs the built
//! command against, through icloud-session's mock mode. From cloudmail v0.9.0 `crates/cloudmail/tests/support/mod.rs`
//! (its iCloud Mail part). Every name and address in it is made up.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub struct FMessage {
    pub uid: String,
    pub folder: String,
    pub thread: String,
    pub message_id: String,
    pub from: String,
    pub to: Vec<String>,
    pub subject: String,
    pub date: i64,
    pub seen: bool,
    pub text: String,
    pub html: Option<String>,
    /// (partId, name, type, bytes)
    pub attachment: Option<(String, String, String, Vec<u8>)>,
    pub references: String,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub in_reply_to: String,
    /// A saved draft's files after its first, as `attachment`.
    pub more_attachments: Vec<(String, String, String, Vec<u8>)>,
    /// A file shown in the text (a picture in the letter): its name.
    pub inline: Option<String>,
}

impl FMessage {
    pub fn new(uid: &str, folder: &str, thread: &str, from: &str, subject: &str, date: i64) -> Self {
        FMessage {
            uid: uid.into(),
            folder: folder.into(),
            thread: thread.into(),
            message_id: format!("<{uid}.{thread}@example.com>"),
            from: from.into(),
            to: vec!["Ann Example <ann@icloud.com>".into()],
            subject: subject.into(),
            date,
            seen: true,
            text: format!("Text of {subject}"),
            html: None,
            attachment: None,
            references: String::new(),
            cc: Vec::new(),
            bcc: Vec::new(),
            in_reply_to: String::new(),
            more_attachments: Vec::new(),
            inline: None,
        }
    }

    fn files(&self) -> impl Iterator<Item = &(String, String, String, Vec<u8>)> {
        self.attachment.iter().chain(&self.more_attachments)
    }

    fn long_header(&self) -> String {
        let mut h = format!(
            "From: {}\r\nTo: {}\r\nSubject: {}\r\nMessage-ID: {}\r\n",
            self.from,
            self.to.join(", "),
            self.subject,
            self.message_id
        );
        if !self.in_reply_to.is_empty() {
            h.push_str(&format!("In-Reply-To: {}\r\n", self.in_reply_to));
        }
        if !self.references.is_empty() {
            h.push_str(&format!("References: {}\r\n", self.references));
        }
        h
    }

    fn parts(&self) -> Vec<Value> {
        let mut parts = vec![
            json!({ "jsonType": "part", "partId": "1", "contentType": "text/plain", "isAttach": false, "size": self.text.len() }),
        ];
        if let Some(h) = &self.html {
            parts.push(json!({ "jsonType": "part", "partId": "2", "contentType": "text/html", "isAttach": false, "size": h.len() }));
        }
        for (id, name, kind, bytes) in self.files() {
            parts.push(json!({ "jsonType": "part", "partId": id, "contentType": kind, "isAttach": true, "size": bytes.len(), "fileName": name, "disposition": "ATTACHMENT" }));
        }
        if let Some(name) = &self.inline {
            parts.push(json!({ "jsonType": "part", "partId": "9", "contentType": "image/png", "isAttach": true, "size": 68, "fileName": name, "disposition": "INLINE" }));
        }
        parts
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub content_type: String,
    pub accept: String,
    pub origin: String,
    pub body: Value,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Default)]
pub struct MailState {
    pub messages: Vec<FMessage>,
    pub log: Vec<Request>,
    pub drafts: Vec<Value>,
    pub sent: Vec<Value>,
    pub uploads: Vec<(HashMap<String, String>, Vec<u8>)>,
    pub account: Value,
    /// Every answer is this HTTP status (421: the session has ended).
    pub status: Option<u16>,
    /// Answers aren't JSON.
    pub garbage: bool,
}

pub type MailShared = Arc<Mutex<MailState>>;

pub struct FakeMail {
    pub url: String,
    pub state: MailShared,
}

impl FakeMail {
    pub fn log(&self, path: &str) -> Vec<Request> {
        self.state
            .lock()
            .unwrap()
            .log
            .iter()
            .filter(|r| r.path.ends_with(path))
            .cloned()
            .collect()
    }

    pub fn seen(&self, uid: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .messages
            .iter()
            .find(|m| m.uid == uid)
            .is_some_and(|m| m.seen)
    }

    pub fn folder_of(&self, uid: &str) -> String {
        self.state
            .lock()
            .unwrap()
            .messages
            .iter()
            .find(|m| m.uid == uid)
            .map(|m| m.folder.clone())
            .unwrap_or_default()
    }
}

/// The mailboxes by their ids in the query service (made up, as all of this).
const MAILBOX_IDS: [(&str, &str); 5] = [
    ("INBOX", "101"),
    ("Archive", "102"),
    ("Deleted Messages", "103"),
    ("Drafts", "104"),
    ("Sent Messages", "105"),
];

fn mailbox_id(folder: &str) -> &'static str {
    MAILBOX_IDS.iter().find(|(f, _)| *f == folder).map_or("", |(_, id)| id)
}

/// Whether a message meets a query-service condition (`message/list`), as far as icloud mail asks: `None` for one
/// this fake does not know, which the real service would answer otherwise.
fn holds(p: &Value, m: &FMessage) -> Option<bool> {
    let e = &p["expression"];
    let this = match (p["type"].as_str()?, e["type"].as_str(), e["property"].as_str()?) {
        ("eq", None, "mboxRef") => p["value"].as_str()? == mailbox_id(&m.folder),
        // Nothing here is marked deleted.
        ("eq", Some("fieldOf"), "flags") if e["value"] == "DELETED" && p["value"] == json!(false) => true,
        ("in", None, "uid") => p["value"]
            .as_array()?
            .iter()
            .any(|u| u.as_u64().map(|u| u.to_string()) == Some(m.uid.clone())),
        ("in", None, "appleThrid") => p["value"]
            .as_array()?
            .iter()
            .any(|t| t.as_str() == Some(m.thread.as_str())),
        ("lt", None, "stateInternalDate") => m.date < p["value"].as_i64()?,
        _ => return None,
    };
    let mut all = this;
    for q in p["and"].as_array().into_iter().flatten() {
        all &= holds(q, m)?;
    }
    Some(all)
}

/// A message as `message/list` gives the properties asked for.
fn listed(m: &FMessage, properties: &[Value]) -> Value {
    let mut o = serde_json::Map::new();
    for p in properties {
        let (key, v) = match p {
            Value::String(name) => (
                name.clone(),
                match name.as_str() {
                    "uid" => json!(m.uid.parse::<u64>().unwrap()),
                    "appleThrid" => json!(m.thread),
                    "mboxRef" => {
                        json!({ "id": mailbox_id(&m.folder), "type": if m.folder == "Drafts" { "VALIDATING" } else { "OWNING" } })
                    }
                    "stateInternalDate" => json!(m.date as f64 / 1000.0),
                    "previewId" => json!(format!("{}-1", m.uid)),
                    // `attach` where `thread/get` says `isAttach`.
                    "parts" => json!(
                        m.parts()
                            .into_iter()
                            .map(|mut p| {
                                let o = p.as_object_mut().unwrap();
                                o.remove("jsonType");
                                let attach = o.remove("isAttach").unwrap();
                                o.insert("attach".into(), attach);
                                p
                            })
                            .collect::<Vec<_>>()
                    ),
                    other => panic!("message/list asked for {other}, which this fake does not give"),
                },
            ),
            // A header, whole, or null.
            _ => {
                let alias = p["alias"].as_str().unwrap().to_string();
                let line = match p["value"].as_str().unwrap() {
                    "From" => m.from.clone(),
                    "To" => m.to.join(", "),
                    "Cc" => m.cc.join(", "),
                    "Bcc" => m.bcc.join(", "),
                    "Subject" => m.subject.clone(),
                    other => panic!("message/list asked for the header {other}"),
                };
                (alias, if line.is_empty() { Value::Null } else { json!(line) })
            }
        };
        o.insert(key, v);
    }
    Value::Object(o)
}

fn thread_digest(list: &[&FMessage], folder: &str) -> Value {
    let latest = list.iter().max_by_key(|m| m.date).unwrap();
    let mut flags = Vec::new();
    if list.iter().filter(|m| m.folder == folder).all(|m| m.seen) {
        flags.push("\\Seen");
    }
    if list.iter().any(|m| m.attachment.is_some()) {
        flags.push("\\HasAttachment");
    }
    // A conversation of the Drafts mailbox is counted as none, as iCloud counts it.
    let (count, in_folder) = if folder == "Drafts" {
        (0, 0)
    } else {
        (list.len(), list.iter().filter(|m| m.folder == folder).count())
    };
    json!({
        "jsonType": "thread", "threadId": latest.thread, "timestamp": latest.date, "count": count, "folderMessageCount": in_folder,
        "senders": list.iter().map(|m| m.from.clone()).collect::<Vec<_>>(), "subject": list.iter().min_by_key(|m| m.date).unwrap().subject, "flags": flags,
        "preview": latest.text, "modseq": 1,
    })
}

fn answer(st: &mut MailState, r: &Request) -> (u16, Vec<u8>) {
    let ok = |v: Value| (200, serde_json::to_vec(&v).unwrap());
    let folder = r.body["sessionHeaders"]["folder"].as_str().unwrap_or("").to_string();
    let headers =
        json!({ "folder": folder, "modseq": 1, "threadmodseq": 1, "condstore": 1, "qresync": 1, "threadmode": 1 });
    match (r.method.as_str(), r.path.as_str()) {
        ("POST", "/mailws2/v1/thread/search") => {
            let words = r.body["searchText"].as_str().map(str::to_lowercase);
            let mut threads: Vec<String> = st
                .messages
                .iter()
                .filter(|m| m.folder == folder)
                .map(|m| m.thread.clone())
                .collect();
            threads.sort();
            threads.dedup();
            let mut list: Vec<Value> = threads
                .iter()
                .map(|t| st.messages.iter().filter(|m| &m.thread == t).collect::<Vec<_>>())
                .filter(|l| {
                    // One text, in one field: `searchType` is the app's anyfield, from, recipient or subject.
                    words.as_ref().is_none_or(|w| {
                        l.iter().any(|m| match r.body["searchType"].as_str() {
                            Some("from") => m.from.to_lowercase().contains(w),
                            Some("recipient") => m.to.iter().any(|to| to.to_lowercase().contains(w)),
                            Some("subject") => m.subject.to_lowercase().contains(w),
                            _ => m.subject.to_lowercase().contains(w) || m.text.to_lowercase().contains(w),
                        })
                    })
                })
                .filter(|l| {
                    r.body["filters"]["unseen"] != json!(true) || l.iter().any(|m| m.folder == folder && !m.seen)
                })
                .map(|l| thread_digest(&l, &folder))
                .filter(|d| {
                    r.body["before"]
                        .as_i64()
                        .is_none_or(|b| d["timestamp"].as_i64().unwrap() < b)
                        && r.body["since"]
                            .as_i64()
                            .is_none_or(|s| d["timestamp"].as_i64().unwrap() > s)
                })
                .collect();
            list.sort_by_key(|d| std::cmp::Reverse(d["timestamp"].as_i64().unwrap()));
            list.truncate(r.body["maxResults"].as_u64().unwrap_or(50) as usize);
            ok(
                json!({ "threadList": list, "folderStatus": { "undeletedMessages": 1, "unseenUndeletedMessages": 0 }, "sessionHeaders": headers, "events": [] }),
            )
        }
        ("POST", "/mailws2/v1/thread/get") => {
            let t = r.body["threadId"].as_str().unwrap_or("");
            // iCloud gives no draft here: a conversation of the Drafts mailbox comes back empty.
            let list: Vec<Value> = st
                .messages
                .iter()
                .filter(|m| m.thread == t && m.folder != "Drafts")
                .map(|m| {
                    json!({
                        "uid": m.uid, "folder": m.folder, "messageId": m.message_id, "from": [m.from], "to": m.to, "cc": m.cc, "bcc": m.bcc, "subject": m.subject, "date": m.date,
                        "modseq": 1, "size": 100, "flags": if m.seen { vec!["\\Seen"] } else { vec![] }, "parts": m.parts(),
                    })
                })
                .collect();
            ok(json!({ "messageMetadataList": list, "sessionHeaders": headers, "events": [] }))
        }
        ("POST", "/mailws2/v1/message/get") => {
            let uid = r.body["uid"].as_str().unwrap_or("");
            let Some(m) = st.messages.iter_mut().find(|m| m.uid == uid && m.folder == folder) else {
                return (404, b"{}".to_vec());
            };
            if r.body["dontMarkAsRead"] != json!(true) {
                m.seen = true;
            }
            let wanted: Vec<String> = r.body["parts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| p.as_str().map(str::to_string))
                .collect();
            let parts: Vec<Value> = wanted
                .iter()
                .filter_map(|p| match p.as_str() {
                    "1" => Some(json!({ "guid": format!("messagepart:{folder}/{uid}-1"), "content": m.text })),
                    "2" => m
                        .html
                        .as_ref()
                        .map(|h| json!({ "guid": format!("messagepart:{folder}/{uid}-2"), "content": h })),
                    _ => None,
                })
                .collect();
            let (header, from, to) = (m.long_header(), vec![m.from.clone()], m.to.clone());
            ok(
                json!({ "guid": format!("message:{folder}/{uid}"), "longHeader": header, "to": to, "from": from, "cc": [], "bcc": [], "contentType": "multipart/mixed", "bimi": {}, "smime": {}, "parts": parts, "sessionHeaders": headers, "events": [] }),
            )
        }
        // The newer query service takes the query alone: a `sessionHeaders` beside it, or the query wrapped, is
        // refused as iCloud refuses it.
        ("POST", "/mailws2/v1/geqs/query" | "/mailws2/v1/message/list")
            if r.body.get("sessionHeaders").is_some() || r.body.get("query").is_some() =>
        {
            (
                400,
                br#"{"errorCode":"BAD_REQUEST","errorDescription":"{\"status\":\"Bad Request\",\"response\":\"malformed request body\"}"}"#.to_vec(),
            )
        }
        ("POST", "/mailws2/v1/geqs/query") => {
            assert_eq!(r.body["domain"], "mailbox");
            let list: Vec<Value> = MAILBOX_IDS
                .iter()
                .enumerate()
                .map(|(n, (name, id))| json!({ "identifier": id, "name": name, "uidValidity": n + 1 }))
                .collect();
            ok(json!({ "domainObjects": list }))
        }
        ("POST", "/mailws2/v1/message/list") => {
            assert_eq!(r.body["domain"], "email");
            let mut found = Vec::new();
            for m in &st.messages {
                match holds(&r.body["predicate"], m) {
                    Some(true) => found.push(m),
                    Some(false) => {}
                    None => return (400, br#"{"errorCode":"BAD_REQUEST","errorDescription":"unknown predicate"}"#.to_vec()),
                }
            }
            if r.body["orderby"]["expressions"][0]["property"] == "stateInternalDate" {
                found.sort_by_key(|m| m.date);
                if r.body["orderby"]["ascending"] == json!(false) {
                    found.reverse();
                }
            }
            found.truncate(r.body["limit"].as_u64().unwrap_or(500) as usize);
            let properties = r.body["properties"].as_array().cloned().unwrap_or_default();
            let list: Vec<Value> = found.iter().map(|m| listed(m, &properties)).collect();
            ok(json!({ "domainObjects": list }))
        }
        ("POST", "/mailws2/v1/message/preview") => {
            let list: Vec<Value> = r.body["previewIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| {
                    let uid = p.as_str()?.strip_suffix("-1")?;
                    let m = st.messages.iter().find(|m| m.uid == uid && m.folder == folder)?;
                    Some(json!({ "messageGuid": format!("{folder}/{uid}"), "preview": m.text.chars().take(100).collect::<String>() }))
                })
                .collect();
            ok(json!({ "result": list, "sessionHeaders": headers, "events": [] }))
        }
        ("POST", "/mailws2/v1/thread/flag") => {
            let ids: Vec<String> = r.body["threadIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| t.as_str().map(str::to_string))
                .collect();
            let seen = r.body["method"] == "ADD";
            assert_eq!(r.body["flags"], json!(["SEEN"]));
            for m in st
                .messages
                .iter_mut()
                .filter(|m| ids.contains(&m.thread) && m.folder == folder)
            {
                m.seen = seen;
            }
            ok(json!({ "sessionHeaders": headers }))
        }
        ("POST", "/mailws2/v1/thread/move") => {
            let ids: Vec<String> = r.body["threadIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| t.as_str().map(str::to_string))
                .collect();
            let dest = r.body["destFolder"].as_str().unwrap_or("").to_string();
            for m in st
                .messages
                .iter_mut()
                .filter(|m| ids.contains(&m.thread) && m.folder == folder)
            {
                m.folder = dest.clone();
            }
            ok(json!({ "sessionHeaders": headers }))
        }
        ("POST", "/mailws2/v1/message/savedraft") => {
            st.drafts.push(r.body.clone());
            let uid = format!("{}", 76 + st.drafts.len());
            // The draft is a message in the Drafts mailbox: alone in a conversation, or, a reply's, in
            // the one it answers. A save that names a draft (`draftGuid`) takes its place.
            if let Some(old) = r.body["draftGuid"].as_str().and_then(|g| g.strip_prefix("Drafts/")) {
                let before = st.messages.len();
                st.messages.retain(|m| !(m.folder == "Drafts" && m.uid == old));
                if st.messages.len() == before {
                    return (
                        404,
                        br#"{"errorCode":"NOT_FOUND","errorDescription":"no such draft"}"#.to_vec(),
                    );
                }
            }
            let list = |v: &Value| -> Vec<String> {
                v.as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|a| a.as_str().map(str::to_string))
                    .collect()
            };
            let answers = r.body["headerInReplyTo"].as_str().unwrap_or("").to_string();
            let thread = st
                .messages
                .iter()
                .find(|m| !answers.is_empty() && m.message_id == answers)
                .map_or(format!("draft-thread-{uid}"), |m| m.thread.clone());
            let mut files: Vec<(String, String, String, Vec<u8>)> = r.body["attachments"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .filter_map(|(i, a)| {
                    let n: usize = a["guid"].as_str()?.strip_prefix("cachedpart:")?.parse().ok()?;
                    let (_, bytes) = st.uploads.get(n - 1)?;
                    Some((
                        format!("{}", i + 3),
                        a["name"].as_str()?.to_string(),
                        a["datatype"].as_str()?.to_string(),
                        bytes.clone(),
                    ))
                })
                .collect();
            let mut m = FMessage::new(
                &uid,
                "Drafts",
                &thread,
                r.body["from"].as_str().unwrap_or(""),
                r.body["subject"].as_str().unwrap_or(""),
                1_790_900_000_000 + st.drafts.len() as i64 * 1000,
            );
            m.to = list(&r.body["to"]);
            m.cc = list(&r.body["cc"]);
            m.bcc = list(&r.body["bcc"]);
            m.text = r.body["textBody"].as_str().unwrap_or("").to_string();
            m.html = r.body["htmlBody"].as_str().map(str::to_string);
            m.in_reply_to = answers;
            m.references = r.body["headerReferences"].as_str().unwrap_or("").to_string();
            if !files.is_empty() {
                m.attachment = Some(files.remove(0));
            }
            m.more_attachments = files;
            st.messages.push(m);
            ok(json!({ "uid": uid }))
        }
        ("POST", "/mailws2/v1/draft/send") => {
            let guid = r.body["messageGuid"].as_str().unwrap_or("");
            let uid = guid.strip_prefix("Drafts/").unwrap_or("");
            let saved = st.messages.iter().position(|m| m.folder == "Drafts" && m.uid == uid);
            match uid
                .parse::<usize>()
                .ok()
                .and_then(|u| st.drafts.get(u.checked_sub(77)?).cloned())
                .zip(saved)
            {
                Some((d, at)) => {
                    st.messages.remove(at);
                    st.sent.push(d);
                    ok(json!({}))
                }
                None => (
                    404,
                    br#"{"errorCode":"NOT_FOUND","errorDescription":"no such draft"}"#.to_vec(),
                ),
            }
        }
        ("POST", "/mailws2/v1/message/part") => {
            st.uploads.push((r.query.clone(), r.bytes.clone()));
            let n = st.uploads.len();
            ok(
                json!({ "uid": "u", "messagePart": { "guid": format!("cachedpart:{n}"), "datatype": r.query["X-type"], "encoding": "base64", "name": r.query["X-name"], "url": format!("https://p00-mccgateway.icloud.com/mailws2/v1/message/part?guid=cachedpart%3A{n}"), "size": r.bytes.len() } }),
            )
        }
        ("GET", "/mailws2/v1/message/part") => {
            let guid = r.query.get("guid").cloned().unwrap_or_default();
            let found = st.messages.iter().find_map(|m| {
                m.files()
                    .find(|(id, ..)| guid == format!("messagepart:{}/{}-{id}", m.folder, m.uid))
                    .map(|(.., b)| b.clone())
            });
            found.map(|b| (200, b)).unwrap_or((404, Vec::new()))
        }
        ("GET", "/mailws2/v1/message/download") => {
            let guid = r.query.get("guid").cloned().unwrap_or_default();
            let found = st
                .messages
                .iter()
                .find(|m| guid == format!("message:{}/{}", m.folder, m.uid))
                .map(|m| format!("{}\r\n{}", m.long_header(), m.text).into_bytes());
            found.map(|b| (200, b)).unwrap_or((404, Vec::new()))
        }
        ("GET", "/cc/mail/v1/account/mock/preference/web/all") => {
            ok(json!({ "account": st.account, "clientPreference": {}, "serverPreference": {} }))
        }
        _ => (
            404,
            br#"{"errorCode":"UNKNOWN","errorDescription":"no such endpoint"}"#.to_vec(),
        ),
    }
}

/// iCloud Mail's web services, for an account with `ann@icloud.com` (and a custom-domain address), on a port of
/// this computer's own. The thread serving it ends with the test's process.
pub fn icloud_mail(messages: Vec<FMessage>) -> FakeMail {
    let server = icloud_session::test_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr().to_ip().unwrap());
    let state: MailShared = Arc::new(Mutex::new(MailState {
        messages,
        account: json!({
            "emailId": "ann", "fullName": "",
            "supportedDomains": [{ "domain": "icloud.com", "allowSendFrom": true }, { "domain": "me.com", "allowSendFrom": false }],
            "aliases": [], "customDomains": [{ "emailId": "hi", "domain": "ann.example", "allowSendFrom": true, "fullName": "Ann at Home" }]
        }),
        ..Default::default()
    }));
    let st = state.clone();
    std::thread::spawn(move || {
        for mut request in server.incoming_requests() {
            let mut bytes = Vec::new();
            let _ = request.as_reader().read_to_end(&mut bytes);
            let target = request.url().to_string();
            let (path, q) = target.split_once('?').unwrap_or((&target, ""));
            let header = |name: &str| {
                request
                    .headers()
                    .iter()
                    .find(|h| h.field.as_str().eq_ignore_ascii_case(name))
                    .map(|h| h.value.as_str().to_string())
                    .unwrap_or_default()
            };
            let req = Request {
                method: request.method().as_str().to_string(),
                path: path.to_string(),
                query: url::form_urlencoded::parse(q.as_bytes()).into_owned().collect(),
                content_type: header("content-type"),
                accept: header("accept"),
                origin: header("origin"),
                body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
                bytes,
            };
            let (status, body) = {
                let mut st = st.lock().unwrap();
                st.log.push(req.clone());
                if let Some(s) = st.status {
                    (s, Vec::new())
                } else if st.garbage {
                    (200, b"<html>Service Unavailable</html>".to_vec())
                } else {
                    answer(&mut st, &req)
                }
            };
            let json = icloud_session::test_http::Header::from_bytes("content-type", "application/json").unwrap();
            let _ = request.respond(
                icloud_session::test_http::Response::from_data(body)
                    .with_status_code(status)
                    .with_header(json),
            );
        }
    });
    FakeMail { url, state }
}
