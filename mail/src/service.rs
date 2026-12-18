//! iCloud Mail the way icloud.com's own Mail app reaches it: its web services, with the signed-in
//! iCloud web session icloud-sessiond holds. From cloud-mail v0.9.0 `crates/cloudmail-api/src/icloud.rs`.
//! Nothing signs in here: when the session ends, `icloud auth sign-in` asks for the sign-in
//! window. Advanced Data Protection doesn't cover Mail, so this works with it on.
//!
//! The protocol below is read from icloud.com's Mail app itself, build `2636Hotfix65`
//! (`https://www.icloud.com/applications/mail2/current/en-us/main.js`, fetched 2026-10-09), which
//! decodes every answer with io-ts codecs, so the field names here are the ones it checks:
//!
//! - Mail calls go to the `mccgateway` webservice, `POST <mccgateway>/mailws2/v1/<path>`, with
//!   `Content-Type`/`Accept: application/json` and the request's fields plus `sessionHeaders`
//!   (`folder`, `modseq`, `threadmodseq`, `condstore: 1`, `qresync: 1`, `threadmode: 1`); `modseq`
//!   and `threadmodseq` may be `null`, which is what the app sends after `MODSEQ_TOO_OLD`, so this
//!   client, which keeps no sync state, always does. Failures carry `{errorCode, errorDescription}`.
//!   The `mccgateway` key also shows in a `/validate` reply quoted on CSDN (blog.csdn.net, 2024).
//! - `thread/search` `{responseType: "THREAD_DIGEST", includeFolderStatus, maxResults, before?,
//!   since?, searchText?, searchType: "anyfield"|"from"|"recipient"|"subject", filters?: {unseen}}` → `threadList[{threadId,
//!   timestamp, senders?, subject?, flags?, count?, preview?}]`; a thread is unread unless its flags
//!   hold `\Seen`. Go-iClient (github.com/Johnw7789/Go-iClient, `icloud/mail.go`) captured the same.
//! - `thread/get` `{threadId, includeLabelIds}` → `messageMetadataList[{uid, folder, messageId,
//!   from[], to[], cc[], bcc[], subject, date, flags[], parts[{partId, contentType, isAttach,
//!   size, fileName, disposition}]}]`: the conversation, across mailboxes.
//! - `message/get` `{uid, parts: [partId], dontMarkAsRead: true}` (session folder: the message's)
//!   → `{longHeader, parts[{guid: "messagepart:<folder>/<uid>-<partId>", content}]}`. The app always sends `dontMarkAsRead`; marking is
//!   its own call, `thread/flag` `{method: "ADD"|"REMOVE", flags: ["SEEN"], threadIds}`.
//! - `thread/move` `{moveMethod: "MOVE", destFolder, threadIds}` (session folder: the source).
//! - Mailboxes by full path: `INBOX`, `Archive`, `Sent Messages` (the app's own constants).
//! - Raw messages: `GET <mccgateway>/mailws2/v1/message/download?guid=message:<folder>/<uid>&dsid=…&filename=…`;
//!   attachments: `GET <mccgateway>/mailws2/v1/message/part?guid=messagepart:<folder>/<uid>-<partId>&type=…&name=…`.
//! - Sending: `message/savedraft` `{date, from: "Name <address>", to[], cc[], bcc[],
//!   headerInReplyTo?, headerReferences?, subject, textBody, htmlBody, attachments[],
//!   webmailClientBuild, isHME}` → `{uid}`, then `draft/send` `{messageGuid: "Drafts/<uid>"}`
//!   (the `Drafts/<uid>` form is Go-iClient's capture). A save that changes a draft already there
//!   names it, `draftGuid: "Drafts/<uid>"`, and the answer's uid is the draft's new one (the app's
//!   compose window sends its draft's guid without the `message:` prefix; read from `main.js` again
//!   2026-12-05). A draft is a message of the `Drafts` mailbox, but iCloud's threads do not show it
//!   (measured on the real service 2026-12-06): `thread/search` there gives each draft's conversation
//!   with `count: 0`, and `thread/get` of it an empty `messageMetadataList`. So drafts are listed, as
//!   the app lists a mailbox, with the newer query service below (`message/list` where `mboxRef` is
//!   the Drafts mailbox's id), their first words come from `message/preview` `{folder, previewIds}`
//!   (session folder `Drafts`) → `result[{messageGuid: "Drafts/<uid>", preview}]`, a draft is read
//!   with `message/get`, and deleted with `thread/move` of its conversation (`appleThrid`) to
//!   `Deleted Messages` (the app has no move of one message: `main.js` read again 2026-12-05), so two
//!   drafts of one conversation cannot be deleted apart. A reply's draft shares its conversation with the mail it answers. Files go first to `message/part`
//!   (`POST ?X-id=&X-type=&X-size=&X-name=`, the file as the body) → `{messagePart: {guid, url}}`,
//!   then into `attachments` as `{guid, name, url, contentID, size, datatype, …}`.
//! - The newer query service (the app's `geqs.*` calls; `main.js` read again 2026-12-06, each shape
//!   tried on the real service that day): `POST <mccgateway>/mailws2/v1/geqs/query` or
//!   `.../message/list` whose body is the query alone, `{domain, predicate, properties, limit?,
//!   orderby?}` (a `sessionHeaders` beside it, or the query wrapped in `query`, is answered `400
//!   malformed request body`) → `{domainObjects}`. A predicate is `{type: "eq"|"in"|"lt"|"gt", expression:
//!   {property} | {type: "fieldOf", property, value}, value, and?: [predicate]}` (`stateInternalDate`
//!   compares in milliseconds in predicates and returns seconds in `domainObjects`); every query leaves
//!   out `flags` `DELETED`. The mailboxes are domain `mailbox` (`isMboxDeleted` false) →
//!   `[{identifier, name}]`, `name` the full path. Messages are domain `email` → `[{uid (a number),
//!   appleThrid (the conversation: `thread/search`'s threadId), stateInternalDate (seconds),
//!   previewId, mboxRef: {id}, parts[{partId, contentType, attach, fileName, size, disposition}]}]`,
//!   and a header asked as `{type: "fieldOf", property: "rfc822HeaderBytes", value: "To", decoder:
//!   "encodedWords", alias}` comes whole under its alias, or null; `orderby` `{expressions:
//!   [{property: "stateInternalDate", type: "property"}], ascending: false}` is newest first.
//! - Your addresses and name: `GET <mcc>/cc/mail/v1/account/<dsid>/preference/web/all?userEntryPoint=/mail/load`
//!   → `account{emailId, supportedDomains[{domain, allowSendFrom}], aliases[{emailId,
//!   supportedDomains, isActive, fullName}], customDomains[{emailId, domain, allowSendFrom,
//!   fullName}], fullName}`. A name left empty there is the signed-in user's, as in the app: here
//!   icloud-session's `full_name`.
//!
//! Every request goes through `icloud_session::Session`, which adds the cookies, `Origin` and
//! `Referer` of icloud.com and the client parameters (`clientBuildNumber`, `clientMasteringNumber`,
//! `clientId`, `dsid`) to the query: `post_json` for the calls, `get` for the settings and the
//! downloads, `post_file` for an upload (from a private temporary file, removed at once). A status
//! outside 2xx comes back as `icloud_session::Error::Http`, whose body is read for
//! `{errorCode, errorDescription}` ([`refused`]).
//!
//! IDs are opaque base64url of the mailbox and its ids: a thread `t…` (the mailbox it was listed in
//! and its threadId), a message `t…/m…` (its mailbox and uid), an attachment `a…`; a draft is
//! `draft:<uid>`.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use icloud_session::Session;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::Mutex;

use crate::address::{address_from, addresses, format_address};
use crate::error::{Error, Result};
use crate::search::{self, AttachmentKind, Found, SearchQuery};
use crate::text::{bare_email, html_to_text, now_ms, split_addresses};
use crate::types::*;

/// What a listing asks for.
#[derive(Debug, Clone, Default)]
pub struct ThreadQuery {
    /// inbox, archive, sent or all
    pub folder: String,
    pub q: Option<String>,
    pub before: Option<i64>,
    pub since: Option<i64>,
    pub limit: u32,
    /// Only unread threads.
    pub unread: bool,
}

pub const INBOX: &str = "INBOX";
pub const ARCHIVE: &str = "Archive";
pub const SENT: &str = "Sent Messages";
/// The `searchType` that looks everywhere in a message.
const ANYFIELD: &str = "anyfield";
/// iCloud Mail's Trash, which empties itself after 30 days.
pub const TRASH: &str = "Deleted Messages";
/// Where iCloud Mail keeps drafts, its own and the ones written here.
pub const DRAFTS: &str = "Drafts";
/// Page size for `message/list` and `message/preview` when listing drafts.
const DRAFT_PAGE: u32 = 50;
/// Most threads one `thread/search` request returns.
pub(crate) const LIST_LIMIT: u32 = 200;
fn mailbox_for(folder: &str) -> Option<&'static str> {
    Some(match folder {
        "inbox" => INBOX,
        "archive" => ARCHIVE,
        "sent" => SENT,
        _ => return None,
    })
}

fn folder_for(mailbox: &str) -> &'static str {
    match mailbox {
        INBOX => "inbox",
        SENT => "sent",
        _ => "archive",
    }
}

#[derive(Serialize, Deserialize)]
struct ThreadRef {
    f: String,
    t: String,
}

#[derive(Serialize, Deserialize)]
struct MessageRef {
    f: String,
    u: String,
}

#[derive(Serialize, Deserialize)]
struct PartRef {
    f: String,
    u: String,
    p: String,
    t: String,
    n: String,
}

fn encode(tag: char, v: &impl Serialize) -> String {
    format!(
        "{tag}{}",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(v).unwrap_or_default())
    )
}

fn decode<T: for<'d> Deserialize<'d>>(tag: char, s: &str) -> Option<T> {
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(s.strip_prefix(tag)?).ok()?).ok()
}

/// `toUTCString()` with GMT spelled `-0000`, as the app dates a draft.
fn draft_date() -> String {
    jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .strftime("%a, %d %b %Y %H:%M:%S -0000")
        .to_string()
}

/// Plain text as HTML: escaped, lines kept.
fn text_html(text: &str) -> String {
    let escaped = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!("<div>{}</div>", escaped.trim_end().replace('\n', "<br>"))
}

/// A message's References, each in angle brackets.
fn references(header: &mail_parser::Message) -> Vec<String> {
    header
        .references()
        .map(|l| l.iter().map(|t| format!("<{t}>")).collect())
        .unwrap_or_default()
}

fn str_of(v: &Value) -> String {
    v.as_str().unwrap_or_default().trim().to_string()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

fn has_flag(v: &Value, flag: &str) -> bool {
    v.as_array().into_iter().flatten().any(|f| f.as_str() == Some(flag))
}

/// The signed-in account's iCloud Mail. It connects to icloud-sessiond on first use and keeps
/// nothing on this computer.
#[derive(Default)]
pub struct Mail {
    transport: icloud_app::SessionTransport,
    own: Mutex<Option<Vec<Address>>>,
    /// The mailboxes' full paths by their ids in the query service.
    mailboxes: Mutex<Option<HashMap<String, String>>>,
}

fn not_found(message: impl Into<String>) -> Error {
    Error::NotFound(message.into())
}

fn usage(message: impl Into<String>) -> Error {
    Error::Usage(message.into())
}

fn unavailable(message: impl Into<String>) -> Error {
    Error::Unavailable(message.into())
}

fn unexpected(what: &str) -> Error {
    Error::Unexpected(format!(
        "iCloud answered {what} with something this version doesn't understand (has icloud.com's Mail changed?)"
    ))
}

/// A request iCloud refused, by the error its answer carries (`{errorCode, errorDescription}`);
/// any other failure of the session as it is.
fn refused(e: icloud_session::Error, what: &str) -> Error {
    let icloud_session::Error::Http { status, body } = e else {
        return Error::Session(e);
    };
    let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let code = str_of(&parsed["errorCode"]);
    let why = if code.is_empty() {
        format!("HTTP {status}")
    } else {
        format!("{code}: {}", str_of(&parsed["errorDescription"]))
    };
    let message = format!("{what} failed ({why})");
    if status == 404 {
        Error::NotFound(message)
    } else {
        Error::Refused { status, message }
    }
}

/// A message's header block, its text and HTML bodies and its files.
type Contents = (String, Option<String>, Option<String>, Vec<Attachment>);
/// A draft, the conversation it lies in, and its reply headers (In-Reply-To, References).
type ReadDraft = (Draft, String, Option<(String, String)>, Unshown);

/// What a draft holds that [`Draft`] does not show, and a change to it must not lose: its text as
/// it was formatted, and the files shown in that text.
struct Unshown {
    html: Option<String>,
    inline: Vec<String>,
}

/// The query service's condition that leaves out what is marked deleted, as the app's queries all have it.
fn undeleted() -> Value {
    json!({ "type": "eq", "expression": { "type": "fieldOf", "property": "flags", "value": "DELETED" }, "value": false })
}

/// A draft as `message/list` gives it, in the shape of a `thread/get` entry (which iCloud does not give for
/// a draft), with the conversation it lies in.
fn draft_entry(o: &Value) -> Option<(Value, String)> {
    let uid = match &o["uid"] {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => return None,
    };
    // Each header comes whole, as one line of addresses, or null.
    let header = |k: &str| -> Vec<String> {
        o[k].as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .into_iter()
            .collect()
    };
    let parts: Vec<Value> = o["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            let mut p = p.clone();
            p["isAttach"] = json!(p["attach"] == json!(true) || p["isAttach"] == json!(true));
            p
        })
        .collect();
    let entry = json!({
        "uid": uid,
        "folder": DRAFTS,
        "from": header("from"),
        "to": header("to"),
        "cc": header("cc"),
        "bcc": header("bcc"),
        "subject": str_of(&o["subject"]),
        // In seconds.
        "date": (o["stateInternalDate"].as_f64().unwrap_or(0.0) * 1000.0).round() as i64,
        "parts": parts,
        "previewId": o["previewId"],
    });
    Some((entry, o["appleThrid"].as_str()?.to_string()))
}

impl Mail {
    pub fn new() -> Self {
        Self::default()
    }

    /// Drops the cached session, sender identities, and mailbox map (e.g. after sign-out or account switch).
    pub fn reset(&self) {
        self.transport.reset();
        *self.own.lock().unwrap_or_else(|p| p.into_inner()) = None;
        *self.mailboxes.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// Runs `f` with the session, clearing cached account state on sign-in or daemon failure.
    fn with_session<T>(&self, f: impl FnOnce(&Session) -> icloud_session::Result<T>) -> icloud_session::Result<T> {
        let res = self.transport.with(f);
        if matches!(
            &res,
            Err(icloud_session::Error::SignInRequired
                | icloud_session::Error::KeyringUnavailable(_)
                | icloud_session::Error::Service(_)
                | icloud_session::Error::Daemon { .. }
                | icloud_session::Error::Http { status: 401 | 421, .. })
        ) {
            self.reset();
        }
        res
    }

    /// The base URL of one of Apple's webservices (as `/validate` named it), without a trailing slash.
    fn webservice(&self, key: &str) -> Result<String> {
        let services = self.with_session(|s| s.webservices())?;
        services
            .url(key)
            .map(|u| u.trim_end_matches('/').to_string())
            .ok_or_else(|| {
                unavailable(format!(
                    "this iCloud account has no `{key}` webservice (is iCloud Mail turned on for it?)"
                ))
            })
    }

    /// `POST <mccgateway>/mailws2/v1/<path>` with `sessionHeaders`.
    fn call(&self, path: &str, folder: Option<&str>, mut body: Value) -> Result<Value> {
        let base = self.webservice("mccgateway")?;
        body["sessionHeaders"] = json!({ "folder": folder, "modseq": null, "threadmodseq": null, "condstore": 1, "qresync": 1, "threadmode": 1 });
        let reply = self
            .with_session(|s| s.post_json(&format!("{base}/mailws2/v1/{path}"), &body))
            .map_err(|e| refused(e, path))?;
        let parsed: Value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
        if !parsed.is_object() {
            return Err(unexpected(path));
        }
        Ok(parsed)
    }

    /// `POST <mccgateway>/mailws2/v1/<path>` with a query of the app's newer query service, which takes the
    /// query alone, no `sessionHeaders`: the `domainObjects` it answers.
    fn query(&self, path: &str, query: Value) -> Result<Vec<Value>> {
        let base = self.webservice("mccgateway")?;
        let reply = self
            .with_session(|s| s.post_json(&format!("{base}/mailws2/v1/{path}"), &query))
            .map_err(|e| refused(e, path))?;
        let parsed: Value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
        parsed["domainObjects"]
            .as_array()
            .cloned()
            .ok_or_else(|| unexpected(path))
    }

    /// The mailboxes' full paths by their ids in the query service (`geqs/query`, domain `mailbox`).
    fn mailboxes(&self) -> Result<HashMap<String, String>> {
        if let Some(known) = self.mailboxes.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return Ok(known);
        }
        let list = self.query(
            "geqs/query",
            json!({
                "domain": "mailbox",
                "predicate": { "type": "eq", "expression": { "type": "property", "property": "isMboxDeleted" }, "value": false },
                "properties": ["identifier", "name"],
            }),
        )?;
        let known: HashMap<String, String> = list
            .iter()
            .filter_map(|m| Some((m["identifier"].as_str()?.to_string(), m["name"].as_str()?.to_string())))
            .collect();
        *self.mailboxes.lock().unwrap_or_else(|p| p.into_inner()) = Some(known.clone());
        Ok(known)
    }

    fn thread_ref(&self, id: &str) -> Result<(String, ThreadRef)> {
        let key = id.split('/').next().unwrap_or_default().to_string();
        let r =
            decode::<ThreadRef>('t', &key).ok_or_else(|| not_found(format!("{id} isn't an iCloud Mail thread ID")))?;
        Ok((key, r))
    }

    fn message_ref(&self, id: &str) -> Result<(String, MessageRef)> {
        let (key, msg) = id
            .split_once('/')
            .ok_or_else(|| usage(format!("{id} is a thread, not a message")))?;
        let r =
            decode::<MessageRef>('m', msg).ok_or_else(|| not_found(format!("{id} isn't an iCloud Mail message ID")))?;
        Ok((key.to_string(), r))
    }

    fn summary(&self, t: &Value, mailbox: &str, own: &[String]) -> Option<ThreadSummary> {
        let thread_id = t["threadId"].as_str()?;
        // "STALE" stands in for a sender the server hasn't resolved yet; the app drops it too.
        let senders: Vec<Address> = strings(&t["senders"])
            .iter()
            .filter(|s| s.as_str() != "STALE")
            .map(|s| address_from(s))
            .filter(|a| a.email.contains('@'))
            .collect();
        let from = senders
            .iter()
            .rev()
            .find(|a| !own.contains(&a.email.to_ascii_lowercase()))
            .or(senders.last())
            .cloned();
        Some(ThreadSummary {
            id: encode(
                't',
                &ThreadRef {
                    f: mailbox.into(),
                    t: thread_id.into(),
                },
            ),
            subject: str_of(&t["subject"]),
            folder: folder_for(mailbox).into(),
            snippet: str_of(&t["preview"]),
            from,
            to_address: None,
            message_count: t["count"].as_i64().unwrap_or(1).max(1),
            unread: !has_flag(&t["flags"], "\\Seen"),
            has_attachments: has_flag(&t["flags"], "\\HasAttachment"),
            last_at: t["timestamp"].as_i64().unwrap_or(0),
        })
    }

    /// A mailbox's threads, newest first; `text` is a field (`anyfield`, `from`, `recipient` or `subject`,
    /// the app's four) and what to find in it.
    fn search_mailbox(&self, mailbox: &str, q: &ThreadQuery, text: Option<(&str, &str)>) -> Result<Vec<ThreadSummary>> {
        let own: Vec<String> = self
            .load_identities()?
            .into_iter()
            .map(|a| a.email.to_ascii_lowercase())
            .collect();
        let mut body = json!({ "responseType": "THREAD_DIGEST", "includeFolderStatus": true, "maxResults": q.limit.clamp(1, LIST_LIMIT) });
        if let Some(before) = q.before {
            body["before"] = json!(before);
        }
        if let Some(since) = q.since {
            body["since"] = json!(since);
        }
        if let Some((field, words)) = text.map(|(f, w)| (f, w.trim())).filter(|(_, w)| !w.is_empty()) {
            body["searchText"] = json!(words);
            body["searchType"] = json!(field);
        }
        if q.unread {
            body["filters"] = json!({ "unseen": true });
        }
        let data = self.call("thread/search", Some(mailbox), body)?;
        let list = data["threadList"]
            .as_array()
            .ok_or_else(|| unexpected("thread/search"))?;
        Ok(list.iter().filter_map(|t| self.summary(t, mailbox, &own)).collect())
    }

    /// Of these threads, those with an attached file of the kind, a few read at a time, stopping once
    /// `limit` matching threads are found when given.
    fn with_attachment_upto(
        &self,
        list: Vec<ThreadSummary>,
        kind: AttachmentKind,
        limit: Option<usize>,
    ) -> Result<Vec<ThreadSummary>> {
        let has = |t: &ThreadSummary| -> Result<bool> {
            let (_, r) = self.thread_ref(&t.id)?;
            Ok(self.thread_messages(&r.f, &r.t)?.iter().any(|m| {
                m["parts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|p| kind.matches(&str_of(&p["fileName"])))
            }))
        };
        let mut out = Vec::new();
        for chunk in list.chunks(8) {
            let found: Vec<Result<bool>> = std::thread::scope(|s| {
                let handles: Vec<_> = chunk.iter().map(|t| s.spawn(|| has(t))).collect();
                handles
                    .into_iter()
                    .map(|h| h.join().unwrap_or_else(|_| Err(unexpected("thread/get"))))
                    .collect()
            });
            for (t, found) in chunk.iter().zip(found) {
                match found {
                    Ok(true) => out.push(t.clone()),
                    Ok(false) => {}
                    // A thread gone since the search is left out; anything else stops it.
                    Err(e) if e.is_not_found() => {}
                    Err(e) => return Err(e),
                }
            }
            if let Some(want) = limit
                && out.len() >= want
            {
                out.truncate(want);
                break;
            }
        }
        Ok(out)
    }

    /// Your addresses, as icloud.com's compose From menu lists them, by the app's own rules: the
    /// primary address on each of its domains, active aliases and custom-domain addresses; those
    /// that can send, else the primary one at icloud.com.
    fn load_identities(&self) -> Result<Vec<Address>> {
        if let Some(own) = self.own.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return Ok(own);
        }
        let full_name = icloud_session::status()?.full_name.unwrap_or_default();
        let base = self.webservice("mcc")?;
        let reply = self
            .with_session(|s| {
                let dsid = s.dsid();
                let url = format!("{base}/cc/mail/v1/account/{dsid}/preference/web/all?userEntryPoint=%2Fmail%2Fload");
                s.get(&url)
            })
            .map_err(|e| refused(e, "reading your Mail settings"))?;
        let data: Value = serde_json::from_slice(&reply.body).map_err(|_| unexpected("preference/web/all"))?;
        own_addresses(&data["account"], &full_name)
            .ok_or_else(|| unexpected("preference/web/all"))
            .and_then(|own| {
                if own.is_empty() {
                    return Err(unavailable("this account has no address iCloud Mail sends from"));
                }
                *self.own.lock().unwrap_or_else(|p| p.into_inner()) = Some(own.clone());
                Ok(own)
            })
    }

    /// The conversation's messages, oldest first.
    fn thread_messages(&self, folder: &str, thread_id: &str) -> Result<Vec<Value>> {
        let data = self.call(
            "thread/get",
            Some(folder),
            json!({ "threadId": thread_id, "includeLabelIds": false }),
        )?;
        let mut list = data["messageMetadataList"]
            .as_array()
            .cloned()
            .ok_or_else(|| unexpected("thread/get"))?;
        list.sort_by_key(|m| m["date"].as_i64().unwrap_or(0));
        Ok(list)
    }

    /// A message's header block and the contents of the given parts, never marking it read.
    fn message_parts(&self, folder: &str, uid: &str, parts: &[String]) -> Result<(String, HashMap<String, String>)> {
        let data = self.call(
            "message/get",
            Some(folder),
            json!({ "uid": uid, "parts": parts, "dontMarkAsRead": true }),
        )?;
        let contents = data["parts"]
            .as_array()
            .ok_or_else(|| unexpected("message/get"))?
            .iter()
            // Each part's guid is `messagepart:<folder>/<uid>-<partId>`.
            .filter_map(|p| {
                let guid = p["guid"].as_str()?;
                let part = guid
                    .strip_prefix("messagepart:")
                    .and_then(|g| g.rsplit_once('-'))
                    .map_or(guid, |(_, id)| id);
                Some((part.to_string(), p["content"].as_str()?.to_string()))
            })
            .collect();
        Ok((data["longHeader"].as_str().unwrap_or_default().to_string(), contents))
    }

    /// A message's header block, its text and HTML bodies and its files, from its `thread/get` entry.
    fn body_and_files(&self, m: &Value) -> Result<Contents> {
        let (folder, uid) = (str_of(&m["folder"]), str_of(&m["uid"]));
        let parts = m["parts"].as_array().cloned().unwrap_or_default();
        let is_attachment = |p: &Value| p["isAttach"] == json!(true) || !str_of(&p["fileName"]).is_empty();
        let body_part = |p: &&Value| {
            !is_attachment(p)
                && matches!(
                    str_of(&p["contentType"]).to_ascii_lowercase().as_str(),
                    "text/plain" | "text/html"
                )
        };
        let body_ids: Vec<String> = parts.iter().filter(body_part).map(|p| str_of(&p["partId"])).collect();
        let (long_header, contents) = self.message_parts(&folder, &uid, &body_ids)?;
        let content_of = |kind: &str| {
            parts
                .iter()
                .filter(body_part)
                .find(|p| str_of(&p["contentType"]).eq_ignore_ascii_case(kind))
                .and_then(|p| contents.get(&str_of(&p["partId"])).cloned())
                .filter(|c| !c.trim().is_empty())
        };
        let html = content_of("text/html");
        let text = content_of("text/plain").or_else(|| html.as_deref().map(html_to_text));
        let attachments = parts
            .iter()
            .filter(|p| is_attachment(p))
            .map(|p| {
                let (part, kind, name) = (
                    str_of(&p["partId"]),
                    str_of(&p["contentType"]).to_ascii_lowercase(),
                    str_of(&p["fileName"]),
                );
                Attachment {
                    id: encode(
                        'a',
                        &PartRef {
                            f: folder.clone(),
                            u: uid.clone(),
                            p: part,
                            t: kind.clone(),
                            n: name.clone(),
                        },
                    ),
                    filename: if name.is_empty() { "attachment".into() } else { name },
                    mime_type: kind,
                    size: p["size"].as_i64().unwrap_or(0),
                    inline: str_of(&p["disposition"]).eq_ignore_ascii_case("INLINE"),
                }
            })
            .collect();
        Ok((long_header, text, html, attachments))
    }

    /// The address a message is from: the one asked for, or the account's first.
    fn sender_identity(&self, from: Option<&str>) -> Result<Address> {
        let own = self.load_identities()?;
        match from.map(bare_email).filter(|f| !f.is_empty()) {
            Some(f) => own
                .iter()
                .find(|a| a.email.eq_ignore_ascii_case(&f))
                .cloned()
                .ok_or_else(|| usage(format!("{f} isn't one of your iCloud Mail addresses"))),
            None => Ok(own[0].clone()),
        }
    }

    /// Saves a message in the Drafts mailbox (`message/savedraft`), as the app does before it sends;
    /// `replaces` is the draft it takes the place of. Returns the draft's uid and the thread a reply
    /// answers. `threading` carries a saved draft's own reply headers over.
    fn save_draft(
        &self,
        req: &SendRequest,
        replaces: Option<&str>,
        threading: Option<(String, String)>,
        html: Option<&str>,
    ) -> Result<(String, Option<String>)> {
        let from = self.sender_identity(req.from.as_deref())?;
        let list = |items: &[String]| -> Result<Vec<String>> {
            let mut out = Vec::new();
            for a in items.iter().flat_map(|i| split_addresses(i)) {
                let parsed = address_from(&a);
                if !parsed.email.contains('@') {
                    return Err(usage(format!("{a:?} is not an email address")));
                }
                out.push(format_address(&parsed));
            }
            Ok(out)
        };
        let mut body = json!({
            "date": draft_date(),
            "from": format_address(&from),
            "to": list(&req.to)?,
            "cc": list(&req.cc)?,
            "bcc": list(&req.bcc)?,
            "subject": req.subject.replace(['\r', '\n'], " "),
            "textBody": req.text,
            "htmlBody": html.map_or_else(|| text_html(&req.text), str::to_string),
            "attachments": [],
            "webmailClientBuild": "current",
            "isHME": false,
        });
        let mut thread_id = None;
        if let Some(target) = req.reply_to_message_id.as_deref() {
            let (key, m) = self.message_ref(target)?;
            let (long_header, _) = self.message_parts(&m.f, &m.u, &[])?;
            let header = mail_parser::MessageParser::default()
                .parse_headers(long_header.as_bytes())
                .ok_or_else(|| unexpected("message/get"))?;
            let message_id = header
                .message_id()
                .map(|i| format!("<{i}>"))
                .ok_or_else(|| usage("the message replied to has no Message-ID"))?;
            let mut refs = references(&header);
            refs.push(message_id.clone());
            body["headerInReplyTo"] = json!(message_id);
            body["headerReferences"] = json!(refs.join(" "));
            thread_id = Some(key);
        } else if let Some((in_reply_to, refs)) = threading {
            body["headerInReplyTo"] = json!(in_reply_to);
            body["headerReferences"] = json!(refs);
        }
        if let Some(uid) = replaces {
            // As the app names the draft a save replaces (`draftGuid`).
            body["draftGuid"] = json!(format!("{DRAFTS}/{uid}"));
        }
        let uploaded: Vec<Value> = req
            .attachments
            .iter()
            .enumerate()
            .map(|(n, a)| self.upload(a, n))
            .collect::<Result<_>>()?;
        body["attachments"] = json!(uploaded);
        let draft = self.call("message/savedraft", None, body)?;
        let uid = draft["uid"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| unexpected("message/savedraft"))?;
        Ok((uid, thread_id))
    }

    /// The uid in `draft:<uid>`.
    fn draft_uid<'a>(&self, id: &'a str) -> Result<&'a str> {
        id.strip_prefix("draft:")
            .filter(|u| !u.is_empty() && !u.contains([':', '/']))
            .ok_or_else(|| not_found(format!("{id} isn't an iCloud Mail draft ID (draft:<uid>)")))
    }

    /// The drafts in the Drafts mailbox, newest first, paging backwards over `stateInternalDate` (`lt`,
    /// in milliseconds as icloud.com's Mail app sends it) until exhausted or `max` entries are gathered.
    /// `only` narrows them to one value of a field (`uid`, `appleThrid`). iCloud's `thread/get` gives no
    /// draft, so its entry is made from this.
    fn draft_entries(&self, only: Option<(&str, Value)>, max: Option<usize>) -> Result<Vec<(Value, String)>> {
        let drafts = self
            .mailboxes()?
            .into_iter()
            .find(|(_, name)| name == DRAFTS)
            .map(|(id, _)| id)
            .ok_or_else(|| unavailable("this account's iCloud Mail has no Drafts mailbox"))?;
        let in_drafts = json!({ "type": "eq", "expression": { "property": "mboxRef" }, "value": drafts });
        let header = |name: &str| json!({ "type": "fieldOf", "property": "rfc822HeaderBytes", "value": name, "decoder": "encodedWords", "alias": name.to_ascii_lowercase() });
        let properties = json!([
            "uid",
            "appleThrid",
            "stateInternalDate",
            "previewId",
            "parts",
            header("From"),
            header("To"),
            header("Cc"),
            header("Bcc"),
            header("Subject")
        ]);
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut before: Option<i64> = None;
        loop {
            let mut and = match only {
                Some(_) => vec![undeleted(), in_drafts.clone()],
                None => vec![undeleted()],
            };
            if let Some(b) = before {
                and.push(json!({ "type": "lt", "expression": { "property": "stateInternalDate" }, "value": b }));
            }
            let predicate = match &only {
                Some((field, value)) => {
                    json!({ "type": "in", "expression": { "property": field }, "value": [value], "and": and })
                }
                None => {
                    let mut p = in_drafts.clone();
                    p["and"] = json!(and);
                    p
                }
            };
            let list = self.query(
                "message/list",
                json!({
                    "domain": "email",
                    "predicate": predicate,
                    "properties": properties,
                    "limit": DRAFT_PAGE,
                    "orderby": { "expressions": [{ "property": "stateInternalDate", "type": "property" }], "ascending": false },
                }),
            )?;
            let full = list.len() >= DRAFT_PAGE as usize;
            let oldest = list
                .iter()
                .filter_map(|o| o["stateInternalDate"].as_f64())
                .map(|s| (s * 1000.0).round() as i64)
                .min();
            let mut added = 0;
            for entry in list.iter().filter_map(draft_entry) {
                if seen.insert(str_of(&entry.0["uid"])) {
                    out.push(entry);
                    added += 1;
                }
            }
            if !full || max.is_some_and(|want| out.len() >= want) {
                break;
            }
            let Some(next) = oldest.and_then(|o| step_before(before, o, added)) else {
                break;
            };
            before = Some(next);
        }
        Ok(out)
    }

    /// The thread each conversation's mail lies in outside Drafts and Trash, as a thread ID: what a reply's
    /// draft answers, which lives in another mailbox (`message/list` by conversation, as the app reads one).
    fn answered(&self, threads: &[String]) -> Result<HashMap<String, String>> {
        if threads.is_empty() {
            return Ok(HashMap::new());
        }
        let mailboxes = self.mailboxes()?;
        let mut out = HashMap::new();
        for chunk in threads.chunks(DRAFT_PAGE as usize) {
            let list = self.query(
                "message/list",
                json!({
                    "domain": "email",
                    "predicate": { "type": "in", "expression": { "property": "appleThrid" }, "value": chunk, "and": [undeleted()] },
                    "properties": ["appleThrid", "mboxRef"],
                }),
            )?;
            for m in &list {
                let (Some(thread), Some(name)) = (
                    m["appleThrid"].as_str(),
                    m["mboxRef"]["id"].as_str().and_then(|id| mailboxes.get(id)),
                ) else {
                    continue;
                };
                if name != DRAFTS && name != TRASH {
                    out.entry(thread.to_string()).or_insert_with(|| {
                        encode(
                            't',
                            &ThreadRef {
                                f: name.clone(),
                                t: thread.to_string(),
                            },
                        )
                    });
                }
            }
        }
        Ok(out)
    }

    /// The drafts' first words by uid (`message/preview` of their `previewId`s).
    fn previews(&self, entries: &[(Value, String)]) -> Result<HashMap<String, String>> {
        let ids: Vec<&str> = entries.iter().filter_map(|(m, _)| m["previewId"].as_str()).collect();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut out = HashMap::new();
        for chunk in ids.chunks(DRAFT_PAGE as usize) {
            let data = self.call(
                "message/preview",
                Some(DRAFTS),
                json!({ "folder": DRAFTS, "previewIds": chunk }),
            )?;
            let list = data["result"].as_array().ok_or_else(|| unexpected("message/preview"))?;
            // Each is named `Drafts/<uid>`.
            for p in list {
                let Some(uid) = p["messageGuid"].as_str().and_then(|g| g.rsplit('/').next()) else {
                    continue;
                };
                let Some(preview) = p["preview"].as_str() else {
                    continue;
                };
                out.insert(uid.to_string(), preview.to_string());
            }
        }
        Ok(out)
    }

    /// A draft from its entry; its text is read separately.
    fn draft_from(&self, m: &Value, answers: Option<String>, text: String, attachments: Vec<Attachment>) -> Draft {
        let people = |v: &Value| -> Vec<Address> { strings(v).iter().flat_map(|s| addresses(s)).collect() };
        Draft {
            id: format!("draft:{}", str_of(&m["uid"])),
            from: strings(&m["from"]).into_iter().next().unwrap_or_default(),
            to: people(&m["to"]),
            cc: people(&m["cc"]),
            bcc: people(&m["bcc"]),
            subject: str_of(&m["subject"]),
            text,
            thread_id: answers,
            attachments,
            updated_at: m["date"].as_i64().unwrap_or(0),
        }
    }

    /// One draft's entry and the conversation it lies in.
    fn find_draft(&self, uid: &str) -> Result<(Value, String)> {
        let missing = || not_found(format!("no iCloud Mail draft {uid} (sent or deleted?)"));
        // iCloud's uids are numbers.
        let n: u64 = uid.parse().map_err(|_| missing())?;
        self.draft_entries(Some(("uid", json!(n))), Some(1))?
            .into_iter()
            .find(|(m, _)| str_of(&m["uid"]) == uid)
            .ok_or_else(missing)
    }

    /// A draft whole, with the reply headers it carries (In-Reply-To, References) and what of it
    /// is not shown.
    fn read_draft(&self, uid: &str) -> Result<ReadDraft> {
        let (m, thread) = self.find_draft(uid)?;
        let answers = self.answered(std::slice::from_ref(&thread))?.remove(&thread);
        let (long_header, text, html, attachments) = self.body_and_files(&m)?;
        let header = mail_parser::MessageParser::default().parse_headers(long_header.as_bytes());
        let threading = header.as_ref().and_then(|h| {
            let in_reply_to = format!("<{}>", h.in_reply_to()?.first()?);
            Some((in_reply_to, references(h).join(" ")))
        });
        let (inline, files): (Vec<_>, Vec<_>) = attachments.into_iter().partition(|a| a.inline);
        let draft = self.draft_from(&m, answers, text.unwrap_or_default(), files);
        let unshown = Unshown {
            html,
            inline: inline.into_iter().map(|a| a.filename).collect(),
        };
        Ok((draft, thread, threading, unshown))
    }

    /// The draft just saved, from what was saved: iCloud answers a save with the uid alone.
    fn saved(&self, uid: &str, req: &SendRequest, thread_id: Option<String>) -> Draft {
        let people = |items: &[String]| -> Vec<Address> {
            items
                .iter()
                .flat_map(|i| split_addresses(i))
                .map(|a| address_from(&a))
                .filter(|a| a.email.contains('@'))
                .collect()
        };
        Draft {
            id: format!("draft:{uid}"),
            from: req.from.clone().unwrap_or_default(),
            to: people(&req.to),
            cc: people(&req.cc),
            bcc: people(&req.bcc),
            subject: req.subject.clone(),
            text: req.text.clone(),
            thread_id,
            // Their IDs are the saved message's parts, which `draft` reads.
            attachments: req
                .attachments
                .iter()
                .map(|a| Attachment {
                    filename: a.filename.clone(),
                    mime_type: a.mime_type.clone(),
                    size: a.content.len() as i64,
                    ..Default::default()
                })
                .collect(),
            updated_at: now_ms(),
        }
    }

    fn get_bytes(&self, url: &str) -> Result<Download> {
        match self.with_session(|s| s.get(url)) {
            Ok(reply) => Ok(Download {
                bytes: reply.body,
                content_type: None,
                filename: None,
            }),
            Err(icloud_session::Error::Http { status: 404, .. }) => {
                Err(not_found("that message or attachment is gone"))
            }
            Err(e) => Err(refused(e, "the download")),
        }
    }

    /// Uploads a file for a draft (`message/part`), returning its `attachments` entry.
    fn upload(&self, a: &OutgoingAttachment, n: usize) -> Result<Value> {
        let base = self.webservice("mccgateway")?;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let mut url =
            url::Url::parse(&format!("{base}/mailws2/v1/message/part")).map_err(|_| unexpected("message/part"))?;
        url.query_pairs_mut()
            .append_pair("X-id", &format!("icloud-mail-{nanos:x}-{n}"))
            .append_pair("X-type", &a.mime_type)
            .append_pair("X-size", &a.content.len().to_string())
            .append_pair("X-name", &a.filename);
        // The session posts a body with its client parameters from a file: one of this process's
        // own (mode 600), gone when the request is.
        let mut file = tempfile::NamedTempFile::new().map_err(icloud_session::Error::Io)?;
        file.write_all(&a.content)
            .and_then(|()| file.flush())
            .map_err(icloud_session::Error::Io)?;
        let reply = self
            .with_session(|s| s.post_file(url.as_str(), "application/octet-stream", file.path()))
            .map_err(|e| refused(e, &format!("uploading {}", a.filename)))?;
        drop(file);
        let data: Value = serde_json::from_slice(&reply.body).map_err(|_| unexpected("message/part"))?;
        let part = &data["messagePart"];
        let (guid, part_url) = (str_of(&part["guid"]), str_of(&part["url"]));
        if guid.is_empty() || part_url.is_empty() {
            return Err(unexpected("message/part"));
        }
        // As the app lists an uploaded part: its URL on the service, by the part's own query.
        let query = part_url.split_once('?').map(|(_, q)| q).unwrap_or("");
        Ok(json!({
            "guid": guid, "name": a.filename, "url": format!("{base}/mailws2/v1/message/part?{query}"), "contentID": null,
            "size": a.content.len(), "mailDropExpirationDate": null, "isMailDropThumbnail": false,
            "datatype": if a.mime_type.is_empty() { "application/octet-stream" } else { a.mime_type.as_str() },
        }))
    }
}

/// The send-from addresses in Mail's account settings (see the module notes); None when the
/// settings don't have the shape the app reads.
fn own_addresses(account: &Value, session_name: &str) -> Option<Vec<Address>> {
    let email_id = str_of(&account["emailId"]);
    if email_id.is_empty() {
        return None;
    }
    let name_of = |v: &Value| {
        Some(str_of(v))
            .filter(|n| !n.is_empty())
            .or_else(|| Some(session_name.to_string()).filter(|n| !n.is_empty()))
    };
    let account_name = name_of(&account["fullName"]);
    // (can send, address, is the primary icloud.com one)
    let mut all: Vec<(bool, Address, bool)> = Vec::new();
    let mut on_domains = |id: &str, domains: &Value, name: Option<String>, primary: bool| {
        for d in domains.as_array().into_iter().flatten() {
            let domain = str_of(&d["domain"]);
            if !domain.is_empty() {
                all.push((
                    d["allowSendFrom"] == json!(true),
                    Address {
                        name: name.clone(),
                        email: format!("{id}@{domain}"),
                    },
                    primary && domain == "icloud.com",
                ));
            }
        }
    };
    on_domains(&email_id, &account["supportedDomains"], account_name.clone(), true);
    for alias in account["aliases"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["isActive"] == json!(true))
    {
        on_domains(
            &str_of(&alias["emailId"]),
            &alias["supportedDomains"],
            name_of(&alias["fullName"]).or(account_name.clone()),
            false,
        );
    }
    for c in account["customDomains"].as_array().into_iter().flatten() {
        let (id, domain) = (str_of(&c["emailId"]), str_of(&c["domain"]));
        if !id.is_empty() && !domain.is_empty() {
            all.push((
                c["allowSendFrom"] == json!(true),
                Address {
                    name: name_of(&c["fullName"]).or(account_name.clone()),
                    email: format!("{id}@{domain}"),
                },
                false,
            ));
        }
    }
    if all.len() == 1 {
        all[0].0 = true;
    }
    let can_send: Vec<Address> = all
        .iter()
        .filter(|(send, _, _)| *send)
        .map(|(_, a, _)| a.clone())
        .collect();
    Some(if can_send.is_empty() {
        all.into_iter()
            .filter(|(_, _, primary)| *primary)
            .map(|(_, a, _)| a)
            .take(1)
            .collect()
    } else {
        can_send
    })
}

impl Mail {
    /// A mailbox's threads (`inbox`, `archive`, `sent`), or all three (`all`), newest first.
    pub fn threads(&self, q: &ThreadQuery) -> Result<Vec<ThreadSummary>> {
        let folder = if q.folder.is_empty() {
            "inbox"
        } else {
            q.folder.as_str()
        };
        let mailboxes: Vec<&str> = match folder {
            "all" => vec![INBOX, ARCHIVE, SENT],
            f => match mailbox_for(f) {
                Some(m) => vec![m],
                None => return Ok(Vec::new()),
            },
        };
        let mut list = if mailboxes.len() <= 1 {
            let mut out = Vec::new();
            for mailbox in mailboxes {
                out.extend(self.search_mailbox(mailbox, q, q.q.as_deref().map(|words| (ANYFIELD, words)))?);
            }
            out
        } else {
            // Warm cached identities once before parallel mailbox queries so
            // workers do not race to fetch `preference/web/all` repeatedly.
            self.load_identities()?;
            let text = q.q.as_deref().map(|words| (ANYFIELD, words));
            let results: Vec<Result<Vec<ThreadSummary>>> = std::thread::scope(|s| {
                let handles: Vec<_> = mailboxes
                    .iter()
                    .map(|&mailbox| s.spawn(move || self.search_mailbox(mailbox, q, text)))
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().unwrap_or_else(|_| Err(unexpected("thread/search"))))
                    .collect()
            });
            let mut out = Vec::new();
            for batch in results {
                out.extend(batch?);
            }
            out
        };
        list.sort_by_key(|t| std::cmp::Reverse(t.last_at));
        list.truncate(q.limit.max(1) as usize);
        Ok(list)
    }

    /// iCloud Mail finds one text in one field a request (`thread/search`), within a mailbox and a time.
    /// So each of the words, `--from`, `--to`, `--subject` and `--exact` is a request and a thread must be
    /// found by all; `--any` is a request a word, a thread found by one; `--none` leaves out what its
    /// words find. The kind of an attachment is read from the thread's parts (`thread/get`). `from` finds
    /// whole names and addresses, not parts of one (seen on the service, 2026-12-04).
    pub fn search(&self, q: &SearchQuery) -> Result<Found> {
        let mailboxes: Vec<&str> = match q.folder.as_deref() {
            None => vec![INBOX, ARCHIVE, SENT],
            Some(f) => mailbox_for(f).into_iter().collect(),
        };
        let given = |v: &'_ Option<String>| {
            v.as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let all: Vec<(&str, String)> = [
            (ANYFIELD, given(&Some(q.words.clone()))),
            (ANYFIELD, given(&q.exact)),
            ("from", given(&q.from)),
            ("recipient", given(&q.to)),
            ("subject", given(&q.subject)),
        ]
        .into_iter()
        .filter_map(|(field, v)| Some((field, v?)))
        .collect();
        let any = q.any.as_deref().map(search::plain_words).unwrap_or_default();
        let none = q.none.as_deref().map(search::plain_words).unwrap_or_default();
        let want = q.limit.max(1) as usize;
        let mut notes = Vec::new();
        // Seen on the service itself (2026-12-04): a text of several words finds them in any order.
        if q.exact.as_deref().is_some_and(|e| e.split_whitespace().count() > 1) {
            notes.push("iCloud Mail finds the words of --exact in any order, not only as the phrase".to_string());
        }
        let mut out = if mailboxes.len() <= 1 {
            let mut out = Vec::new();
            for mailbox in mailboxes {
                out.extend(self.search_mailbox_for(mailbox, q, &all, &any, &none, want)?);
            }
            out
        } else {
            self.load_identities()?;
            let (all_ref, any_ref, none_ref) = (all.as_slice(), any.as_slice(), none.as_slice());
            let results: Vec<Result<Vec<ThreadSummary>>> = std::thread::scope(|s| {
                let handles: Vec<_> = mailboxes
                    .iter()
                    .map(|&mailbox| {
                        s.spawn(move || self.search_mailbox_for(mailbox, q, all_ref, any_ref, none_ref, want))
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().unwrap_or_else(|_| Err(unexpected("thread/search"))))
                    .collect()
            });
            let mut out = Vec::new();
            for batch in results {
                out.extend(batch?);
            }
            out
        };
        out.sort_by_key(|t| std::cmp::Reverse(t.last_at));
        out.truncate(want);
        Ok(Found { threads: out, notes })
    }

    /// Searches one mailbox, paging `thread/search` backwards via `before` cursors until `want` matching
    /// threads are gathered or the mailbox is exhausted. Multi-term queries advance time-windowed cursors
    /// (leapfrogging past exhausted bounds) and evaluate `--none` strictly over each candidate window.
    fn search_mailbox_for(
        &self,
        mailbox: &str,
        q: &SearchQuery,
        all: &[(&str, String)],
        any: &[String],
        none: &[String],
        want: usize,
    ) -> Result<Vec<ThreadSummary>> {
        let narrowed = all.len() + any.len() + none.len() > 1 || q.attachment.is_some();
        if !narrowed {
            let text = all.first().map(|(f, t)| (*f, t.as_str()));
            let mut stream = SearchStream::new(mailbox, text, q.since, q.before);
            let first_limit = (want as u32).min(LIST_LIMIT);
            while !stream.exhausted && stream.items.len() < want {
                let limit = if stream.unstarted { first_limit } else { LIST_LIMIT };
                stream.fetch_page(self, limit, None, None)?;
            }
            return Ok(stream.items);
        }

        let mut groups: Vec<TermGroup<'_>> = all
            .iter()
            .map(|(f, t)| TermGroup::one(SearchStream::new(mailbox, Some((*f, t.as_str())), q.since, q.before)))
            .collect();
        if !any.is_empty() {
            groups.push(TermGroup(
                any.iter()
                    .map(|w| SearchStream::new(mailbox, Some((ANYFIELD, w.as_str())), q.since, q.before))
                    .collect(),
            ));
        }
        if groups.is_empty() {
            groups.push(TermGroup::one(SearchStream::new(mailbox, None, q.since, q.before)));
        }

        // Prime every positive group with its first page, propagating exhausted time bounds immediately.
        let mut init_cap: Option<i64> = None;
        let mut init_floor: Option<i64> = None;
        for g in &mut groups {
            g.fetch_next(self, LIST_LIMIT, init_cap, init_floor)?;
            if g.is_exhausted() {
                let Some((cap, floor)) = g.tighten_bounds(None, init_cap, init_floor) else {
                    return Ok(Vec::new());
                };
                (init_cap, init_floor) = (cap, floor);
            }
        }

        let mut confirmed = Vec::new();
        let mut evaluated = HashSet::new();
        loop {
            let watermark = groups.iter().filter_map(TermGroup::known_above).max();
            let mut candidates = Vec::new();
            let anchor = groups
                .iter()
                .enumerate()
                .min_by_key(|(_, g)| g.len())
                .map_or(0, |(i, _)| i);
            groups[anchor].for_each_item(|t| {
                if watermark.is_none_or(|w| t.last_at >= w)
                    && evaluated.insert(t.id.clone())
                    && groups.iter().all(|g| g.contains(&t.id))
                {
                    candidates.push(t.clone());
                }
            });
            candidates.sort_by_key(|t| std::cmp::Reverse(t.last_at));
            if q.attachment.is_some() {
                candidates.retain(|t| t.has_attachments);
            }
            if !candidates.is_empty() && !none.is_empty() {
                let min_ts = candidates.iter().map(|t| t.last_at).min().unwrap_or(i64::MIN);
                let max_ts = candidates.iter().map(|t| t.last_at).max().unwrap_or(i64::MAX);
                let win_since = Some(
                    q.since
                        .map_or(min_ts.saturating_sub(1), |s| s.max(min_ts.saturating_sub(1))),
                );
                let win_before = Some(
                    q.before
                        .map_or(max_ts.saturating_add(1), |b| b.min(max_ts.saturating_add(1))),
                );
                for word in none {
                    let mut excl = SearchStream::new(mailbox, Some((ANYFIELD, word.as_str())), win_since, win_before);
                    while !excl.exhausted {
                        excl.fetch_page(self, LIST_LIMIT, None, None)?;
                    }
                    candidates.retain(|t| !excl.ids.contains(&t.id));
                    if candidates.is_empty() {
                        break;
                    }
                }
            }
            if let Some(kind) = q.attachment
                && kind != AttachmentKind::Any
                && !candidates.is_empty()
            {
                let need = want.saturating_sub(confirmed.len());
                candidates = self.with_attachment_upto(candidates, kind, Some(need))?;
            }
            confirmed.extend(candidates);
            if confirmed.len() >= want || watermark.is_none() {
                break;
            }
            let mut cap_before: Option<i64> = None;
            let mut floor_since: Option<i64> = None;
            for g in &groups {
                if g.is_exhausted() {
                    let Some((cap, floor)) = g.tighten_bounds(watermark, cap_before, floor_since) else {
                        return Ok(confirmed);
                    };
                    (cap_before, floor_since) = (cap, floor);
                }
            }
            let Some(next_idx) = groups
                .iter()
                .enumerate()
                .filter_map(|(i, g)| g.known_above().map(|k| (i, k)))
                .max_by_key(|(_, k)| *k)
                .map(|(i, _)| i)
            else {
                break;
            };
            groups[next_idx].fetch_next(self, LIST_LIMIT, cap_before, floor_since)?;
        }
        Ok(confirmed)
    }

    /// A thread whole, never marking it read.
    pub fn thread(&self, id: &str) -> Result<ThreadDetail> {
        let (key, r) = self.thread_ref(id)?;
        let own: Vec<String> = self
            .load_identities()?
            .into_iter()
            .map(|a| a.email.to_ascii_lowercase())
            .collect();
        // A reply written and not yet sent lies in the conversation it answers; it is a draft, not mail.
        let mut list = self.thread_messages(&r.f, &r.t)?;
        list.retain(|m| str_of(&m["folder"]) != DRAFTS);
        if list.is_empty() {
            return Err(not_found(format!("no iCloud Mail thread {id} (moved or deleted?)")));
        }
        let thread_id = key.clone();
        // Fetch message bodies in parallel chunks of 8 (matching
        // `with_attachment_upto`), keeping single-message threads inline.
        let mut bodies = Vec::with_capacity(list.len());
        if list.len() == 1 {
            bodies.push(self.body_and_files(&list[0])?);
        } else {
            for chunk in list.chunks(8) {
                let fetched: Vec<Result<_>> = std::thread::scope(|s| {
                    let handles: Vec<_> = chunk.iter().map(|m| s.spawn(|| self.body_and_files(m))).collect();
                    handles
                        .into_iter()
                        .map(|h| h.join().unwrap_or_else(|_| Err(unexpected("message/get"))))
                        .collect()
                });
                for item in fetched {
                    bodies.push(item?);
                }
            }
        }
        let mut messages = Vec::with_capacity(list.len());
        for (m, (long_header, text, html, attachments)) in list.iter().zip(bodies) {
            let (folder, uid) = (str_of(&m["folder"]), str_of(&m["uid"]));
            let header = mail_parser::MessageParser::default().parse_headers(long_header.as_bytes());
            let reply_to = header
                .as_ref()
                .and_then(|h| h.reply_to())
                .map(|a| {
                    a.mailboxes()
                        .filter_map(|x| {
                            Some(Address {
                                name: x.name().map(str::to_string),
                                email: x.address()?.to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let from = strings(&m["from"]).first().map(|s| address_from(s)).unwrap_or_default();
            let message_id = str_of(&m["messageId"]);
            messages.push(Message {
                id: format!(
                    "{key}/{}",
                    encode(
                        'm',
                        &MessageRef {
                            f: folder.clone(),
                            u: uid.clone()
                        }
                    )
                ),
                thread_id: thread_id.clone(),
                outgoing: folder == SENT || own.contains(&from.email.to_ascii_lowercase()),
                to: strings(&m["to"]).iter().flat_map(|s| addresses(s)).collect(),
                cc: strings(&m["cc"]).iter().flat_map(|s| addresses(s)).collect(),
                reply_to,
                from,
                subject: str_of(&m["subject"]),
                date: m["date"].as_i64().unwrap_or(0),
                text,
                html,
                message_id: Some(message_id).filter(|i| !i.is_empty()),
                attachments,
            });
        }
        let latest = messages.last().expect("a thread has a message");
        let latest_in = messages.iter().rev().find(|m| !m.outgoing).unwrap_or(latest);
        let summary = ThreadSummary {
            id: thread_id,
            subject: messages.first().map(|m| m.subject.clone()).unwrap_or_default(),
            folder: folder_for(&r.f).into(),
            snippet: String::new(),
            from: Some(latest_in.from.clone()),
            to_address: latest_in
                .to
                .iter()
                .chain(&latest_in.cc)
                .find(|a| own.contains(&a.email.to_ascii_lowercase()))
                .map(|a| a.email.to_ascii_lowercase())
                .or_else(|| own.first().cloned()),
            message_count: messages.len() as i64,
            unread: list.iter().any(|m| !has_flag(&m["flags"], "\\Seen")),
            has_attachments: messages.iter().any(|m| m.attachments.iter().any(|a| !a.inline)),
            last_at: latest.date,
        };
        Ok(ThreadDetail {
            thread: summary,
            messages,
        })
    }

    pub fn move_thread(&self, id: &str, folder: &str) -> Result<()> {
        let dest = match folder {
            "archive" => ARCHIVE,
            "inbox" => INBOX,
            other => {
                return Err(usage(format!(
                    "iCloud Mail threads move between the Inbox and the Archive, not \"{other}\""
                )));
            }
        };
        let (_, r) = self.thread_ref(id)?;
        self.call(
            "thread/move",
            Some(&r.f),
            json!({ "moveMethod": "MOVE", "destFolder": dest, "threadIds": [r.t] }),
        )
        .map(drop)
    }

    /// The ID a thread has once [`Mail::move_thread`] has moved it to `folder` (`archive` or `inbox`): an ID names the
    /// mailbox it was listed in, so the thread is known there by another one. None for what is not a thread's ID or
    /// a folder threads move to.
    pub fn moved_id(id: &str, folder: &str) -> Option<String> {
        let key = id.split('/').next()?;
        let r = decode::<ThreadRef>('t', key)?;
        let f = mailbox_for(folder).filter(|_| matches!(folder, "archive" | "inbox"))?;
        Some(encode(
            't',
            &ThreadRef {
                f: f.to_string(),
                t: r.t,
            },
        ))
    }

    pub fn delete_thread(&self, id: &str) -> Result<()> {
        let (_, r) = self.thread_ref(id)?;
        self.call(
            "thread/move",
            Some(&r.f),
            json!({ "moveMethod": "MOVE", "destFolder": TRASH, "threadIds": [r.t] }),
        )
        .map(drop)
    }

    pub fn set_unread(&self, id: &str, unread: bool) -> Result<()> {
        let (_, r) = self.thread_ref(id)?;
        self.call(
            "thread/flag",
            Some(&r.f),
            json!({ "method": if unread { "REMOVE" } else { "ADD" }, "flags": ["SEEN"], "threadIds": [r.t] }),
        )
        .map(drop)
    }

    /// Applies optional read/unread flag updates and/or archive/inbox moves across
    /// `ids`, batching valid thread IDs by source mailbox (chunks of 100) into one
    /// `thread/flag` and/or `thread/move` call per folder.
    pub fn edit_threads(
        &self,
        ids: &[String],
        unread: Option<bool>,
        folder: Option<&str>,
    ) -> Result<Vec<(Vec<usize>, Result<()>)>> {
        let dest = match folder {
            None => None,
            Some("archive") => Some(ARCHIVE),
            Some("inbox") => Some(INBOX),
            Some(other) => {
                return Err(usage(format!(
                    "iCloud Mail threads move between the Inbox and the Archive, not \"{other}\""
                )));
            }
        };
        Ok(self.batch_thread_ops(ids, unread, dest))
    }

    /// Moves `ids` to iCloud Mail's Trash, batching valid thread IDs by source
    /// mailbox (chunks of 100) into one `thread/move` call per folder.
    pub fn delete_threads(&self, ids: &[String]) -> Vec<(Vec<usize>, Result<()>)> {
        self.batch_thread_ops(ids, None, Some(TRASH))
    }

    fn batch_thread_ops(
        &self,
        ids: &[String],
        unread: Option<bool>,
        dest: Option<&str>,
    ) -> Vec<(Vec<usize>, Result<()>)> {
        const BATCH_LIMIT: usize = 100;
        let mut results: Vec<(Vec<usize>, Result<()>)> = Vec::new();
        let mut by_folder: Vec<(String, Vec<(usize, String)>)> = Vec::new();
        for (idx, id) in ids.iter().enumerate() {
            match self.thread_ref(id) {
                Ok((_, r)) => {
                    if let Some((_, entries)) = by_folder.iter_mut().find(|(f, _)| *f == r.f) {
                        entries.push((idx, r.t));
                    } else {
                        by_folder.push((r.f, vec![(idx, r.t)]));
                    }
                }
                Err(e) => results.push((vec![idx], Err(e))),
            }
        }
        for (source_folder, entries) in by_folder {
            for chunk in entries.chunks(BATCH_LIMIT) {
                let indices: Vec<usize> = chunk.iter().map(|(i, _)| *i).collect();
                let thread_ids: Vec<&str> = chunk.iter().map(|(_, t)| t.as_str()).collect();
                let mut outcome: Result<()> = Ok(());
                if let Some(unread) = unread {
                    outcome = self
                        .call(
                            "thread/flag",
                            Some(&source_folder),
                            json!({
                                "method": if unread { "REMOVE" } else { "ADD" },
                                "flags": ["SEEN"],
                                "threadIds": thread_ids,
                            }),
                        )
                        .map(drop);
                }
                if outcome.is_ok()
                    && let Some(dest) = dest
                {
                    outcome = self
                        .call(
                            "thread/move",
                            Some(&source_folder),
                            json!({
                                "moveMethod": "MOVE",
                                "destFolder": dest,
                                "threadIds": thread_ids,
                            }),
                        )
                        .map(drop);
                }
                results.push((indices, outcome));
            }
        }
        results
    }

    /// The addresses the account sends from, its usual one first.
    pub fn identities(&self) -> Result<Vec<Address>> {
        self.load_identities()
    }

    pub fn send(&self, req: &SendRequest) -> Result<SendResponse> {
        let (uid, thread_id) = self.save_draft(req, None, None, None)?;
        self.call("draft/send", None, json!({ "messageGuid": format!("{DRAFTS}/{uid}") }))?;
        Ok(SendResponse { thread_id })
    }

    pub fn drafts(&self) -> Result<Vec<Draft>> {
        self.drafts_upto(None)
    }

    /// Drafts newest first, stopping once `max` entries have been gathered when given (for paged listings).
    pub(crate) fn drafts_upto(&self, max: Option<usize>) -> Result<Vec<Draft>> {
        let mut entries = self.draft_entries(None, max)?;
        entries.sort_by_key(|(m, _)| std::cmp::Reverse(m["date"].as_i64().unwrap_or(0)));
        if let Some(want) = max {
            entries.truncate(want);
        }
        let mut threads: Vec<String> = entries.iter().map(|(_, t)| t.clone()).collect();
        threads.sort();
        threads.dedup();
        let answers = self.answered(&threads)?;
        let previews = self.previews(&entries)?;
        let mut out: Vec<Draft> = entries
            .iter()
            .map(|(m, thread)| {
                let files = m["parts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|p| p["isAttach"] == json!(true))
                    .map(|p| Attachment {
                        filename: str_of(&p["fileName"]),
                        mime_type: str_of(&p["contentType"]).to_ascii_lowercase(),
                        size: p["size"].as_i64().unwrap_or(0),
                        ..Default::default()
                    })
                    .collect();
                // Its first words, as iCloud lists them; `draft` reads the text whole.
                let text = previews.get(&str_of(&m["uid"])).cloned().unwrap_or_default();
                self.draft_from(m, answers.get(thread).cloned(), text, files)
            })
            .collect();
        out.sort_by_key(|d| std::cmp::Reverse(d.updated_at));
        Ok(out)
    }

    pub fn draft(&self, id: &str) -> Result<Draft> {
        self.read_draft(self.draft_uid(id)?).map(|(d, ..)| d)
    }

    pub fn create_draft(&self, req: &SendRequest) -> Result<Draft> {
        let (uid, thread_id) = self.save_draft(req, None, None, None)?;
        if !req.attachments.is_empty()
            && let Ok((d, ..)) = self.read_draft(&uid)
        {
            return Ok(d);
        }
        Ok(self.saved(&uid, req, thread_id))
    }

    pub fn update_draft(&self, id: &str, edit: &DraftEdit) -> Result<Draft> {
        let uid = self.draft_uid(id)?;
        let (draft, _, threading, unshown) = self.read_draft(uid)?;
        // A save takes the draft whole, and the app's way of saving a file shown in the text is
        // not established: refused, rather than saved without it.
        if !unshown.inline.is_empty() {
            return Err(usage(inline_refusal(id, &unshown.inline)));
        }
        let (mut req, kept) = edit.applied(&draft);
        // iCloud takes a draft whole: the files that stay are fetched and put back.
        let mut files = Vec::new();
        for a in kept {
            let got = self.download_attachment(&a.id)?;
            files.push(OutgoingAttachment {
                filename: a.filename,
                mime_type: a.mime_type,
                content: got.bytes,
            });
        }
        files.append(&mut req.attachments);
        crate::attach::check_limit(&files, crate::attach::LIMIT)?;
        req.attachments = files;
        // The saved draft takes the old one's place, under a new uid.
        // The text keeps its formatting unless a new text was given, which is plain.
        let html = unshown.html.filter(|_| edit.text.is_none());
        let (new_uid, _) = self.save_draft(&req, Some(uid), threading, html.as_deref())?;
        if !req.attachments.is_empty()
            && let Ok((d, ..)) = self.read_draft(&new_uid)
        {
            return Ok(d);
        }
        Ok(self.saved(&new_uid, &req, draft.thread_id))
    }

    pub fn send_draft(&self, id: &str) -> Result<SendResponse> {
        let uid = self.draft_uid(id)?;
        self.call("draft/send", None, json!({ "messageGuid": format!("{DRAFTS}/{uid}") }))?;
        Ok(SendResponse { thread_id: None })
    }

    /// To iCloud Mail's Trash. iCloud moves a conversation's messages in a mailbox together
    /// (`thread/move`, the only move the app has), so a draft that shares its conversation with
    /// another draft cannot be deleted alone: it is refused rather than take the other with it.
    pub fn delete_draft(&self, id: &str) -> Result<()> {
        let uid = self.draft_uid(id)?;
        let (_, thread) = self.find_draft(uid)?;
        let others: Vec<String> = self
            .draft_entries(Some(("appleThrid", json!(thread))), None)?
            .iter()
            .map(|(m, _)| str_of(&m["uid"]))
            .filter(|other| other != uid)
            .map(|other| format!("draft:{other}"))
            .collect();
        if !others.is_empty() {
            return Err(usage(format!(
                "{id} shares its conversation with {}, and iCloud Mail deletes a conversation's drafts together: delete them in iCloud Mail, or send one first",
                others.join(" and ")
            )));
        }
        self.call(
            "thread/move",
            Some(DRAFTS),
            json!({ "moveMethod": "MOVE", "destFolder": TRASH, "threadIds": [thread] }),
        )?;
        Ok(())
    }

    pub fn download_attachment(&self, id: &str) -> Result<Download> {
        let p =
            decode::<PartRef>('a', id).ok_or_else(|| not_found(format!("{id} isn't an iCloud Mail attachment ID")))?;
        // A Mail Drop file (`mailDropStreamingUrl`, no partId) lives on Apple's servers for 30 days,
        // not in the message.
        if p.p.is_empty() {
            return Err(usage(format!(
                "{} is a Mail Drop link, not part of the message; open it in iCloud Mail on the web",
                p.n
            )));
        }
        let base = self.webservice("mccgateway")?;
        let mut url =
            url::Url::parse(&format!("{base}/mailws2/v1/message/part")).map_err(|_| unexpected("message/part"))?;
        url.query_pairs_mut()
            .append_pair("guid", &format!("messagepart:{}/{}-{}", p.f, p.u, p.p))
            .append_pair("type", &p.t)
            .append_pair("name", &p.n);
        let mut d = self.get_bytes(url.as_str())?;
        d.content_type = Some(p.t).filter(|t| !t.is_empty());
        d.filename = Some(p.n).filter(|n| !n.is_empty());
        Ok(d)
    }

    pub fn raw_message(&self, id: &str) -> Result<Vec<u8>> {
        let (_, m) = self.message_ref(id)?;
        let base = self.webservice("mccgateway")?;
        let dsid = self.with_session(|s| Ok(s.dsid().to_string()))?;
        let mut url = url::Url::parse(&format!("{base}/mailws2/v1/message/download"))
            .map_err(|_| unexpected("message/download"))?;
        url.query_pairs_mut()
            .append_pair("guid", &format!("message:{}/{}", m.f, m.u))
            .append_pair("dsid", &dsid)
            .append_pair("filename", "message.eml");
        Ok(self.get_bytes(url.as_str())?.bytes)
    }
}

/// Cursor-paged `thread/search` stream for one mailbox and one optional `(field, text)` term.
struct SearchStream<'a> {
    mailbox: &'a str,
    text: Option<(&'a str, &'a str)>,
    since: Option<i64>,
    before: Option<i64>,
    items: Vec<ThreadSummary>,
    ids: HashSet<String>,
    exhausted: bool,
    /// When `Some(w)`, every matching thread with `last_at >= w` has already been fetched.
    /// `None` once `exhausted`.
    known_above: Option<i64>,
    unstarted: bool,
}

impl<'a> SearchStream<'a> {
    fn new(mailbox: &'a str, text: Option<(&'a str, &'a str)>, since: Option<i64>, before: Option<i64>) -> Self {
        Self {
            mailbox,
            text,
            since,
            before,
            items: Vec::new(),
            ids: HashSet::new(),
            exhausted: false,
            known_above: None,
            unstarted: true,
        }
    }

    fn fetch_page(&mut self, mail: &Mail, limit: u32, cap_before: Option<i64>, floor_since: Option<i64>) -> Result<()> {
        if self.exhausted {
            return Ok(());
        }
        if let Some(cap) = cap_before {
            self.before = Some(self.before.map_or(cap, |b| b.min(cap)));
        }
        let eff_since = match (self.since, floor_since) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        if let (Some(s), Some(b)) = (eff_since, self.before)
            && b <= s
        {
            self.unstarted = false;
            self.exhausted = true;
            self.known_above = None;
            return Ok(());
        }
        let page = mail.search_mailbox(
            self.mailbox,
            &ThreadQuery {
                before: self.before,
                since: eff_since,
                limit,
                ..Default::default()
            },
            self.text,
        )?;
        self.unstarted = false;
        let page_limit = limit.clamp(1, LIST_LIMIT) as usize;
        let full = page.len() >= page_limit;
        let oldest = page.iter().map(|t| t.last_at).min();
        let mut added = 0usize;
        for t in page {
            if self.ids.insert(t.id.clone()) {
                self.items.push(t);
                added += 1;
            }
        }
        if !full {
            self.exhausted = true;
            self.known_above = None;
            return Ok(());
        }
        match oldest.and_then(|o| step_before(self.before, o, added)) {
            Some(next) if eff_since.is_none_or(|s| next > s) => {
                self.before = Some(next);
                self.known_above = Some(next);
            }
            _ => {
                self.exhausted = true;
                self.known_above = None;
            }
        }
        Ok(())
    }
}

/// Steps an exclusive `before` / `lt` cursor backwards past `oldest`: tries `oldest + 1` first so
/// same-timestamp entries across a page boundary are deduped rather than skipped, falling back to
/// `oldest` when `oldest + 1` would not make progress. Returns `None` if no progress is possible.
fn step_before(prev: Option<i64>, oldest: i64, added: usize) -> Option<i64> {
    match (prev, oldest.checked_add(1)) {
        (Some(p), Some(cand)) if cand < p && added > 0 => Some(cand),
        (None, Some(cand)) if added > 0 => Some(cand),
        (Some(p), _) if oldest < p => Some(oldest),
        (None, _) => Some(oldest),
        _ => None,
    }
}

/// One positive constraint in a mailbox search: a single term or the union of `--any` terms.
struct TermGroup<'a>(Vec<SearchStream<'a>>);

impl<'a> TermGroup<'a> {
    fn one(stream: SearchStream<'a>) -> Self {
        Self(vec![stream])
    }

    fn is_exhausted(&self) -> bool {
        self.0.iter().all(|s| s.exhausted)
    }

    fn len(&self) -> usize {
        self.0.iter().map(|s| s.items.len()).sum()
    }

    fn known_above(&self) -> Option<i64> {
        self.0.iter().filter_map(|s| s.known_above).max()
    }

    fn contains(&self, id: &str) -> bool {
        self.0.iter().any(|s| s.ids.contains(id))
    }

    /// Tightens `(cap_before, floor_since)` from an exhausted group's remaining timestamps below `watermark`.
    /// Returns `None` if this group has no items left below `watermark` (so the intersection cannot grow).
    fn tighten_bounds(
        &self,
        watermark: Option<i64>,
        cap_before: Option<i64>,
        floor_since: Option<i64>,
    ) -> Option<(Option<i64>, Option<i64>)> {
        let mut max_below: Option<i64> = None;
        let mut min_ts: Option<i64> = None;
        self.for_each_item(|t| {
            if watermark.is_none_or(|w| t.last_at < w) {
                max_below = Some(max_below.map_or(t.last_at, |b| b.max(t.last_at)));
            }
            min_ts = Some(min_ts.map_or(t.last_at, |l| l.min(t.last_at)));
        });
        let cap = max_below?.saturating_add(1);
        let next_cap = Some(cap_before.map_or(cap, |c| c.min(cap)));
        let next_floor = min_ts.map(|m| {
            let fl = m.saturating_sub(1);
            floor_since.map_or(fl, |f| f.max(fl))
        });
        Some((next_cap, next_floor.or(floor_since)))
    }

    fn for_each_item(&self, mut f: impl FnMut(&ThreadSummary)) {
        for s in &self.0 {
            s.items.iter().for_each(&mut f);
        }
    }

    fn fetch_next(&mut self, mail: &Mail, limit: u32, cap_before: Option<i64>, floor_since: Option<i64>) -> Result<()> {
        if self.0.iter().any(|s| s.unstarted) {
            for s in self.0.iter_mut().filter(|s| s.unstarted) {
                s.fetch_page(mail, limit, cap_before, floor_since)?;
            }
            return Ok(());
        }
        if let Some(next) = self
            .0
            .iter_mut()
            .filter(|s| !s.exhausted)
            .max_by_key(|s| s.known_above.unwrap_or(i64::MIN))
        {
            next.fetch_page(mail, limit, cap_before, floor_since)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_survive_any_mailbox_or_thread_id() {
        let ic = Mail::new();
        let t = encode(
            't',
            &ThreadRef {
                f: "Sent Messages".into(),
                t: "a/b:c#d".into(),
            },
        );
        let (_, r) = ic.thread_ref(&t).unwrap();
        assert_eq!((r.f.as_str(), r.t.as_str()), ("Sent Messages", "a/b:c#d"));
        let m = format!(
            "{t}/{}",
            encode(
                'm',
                &MessageRef {
                    f: "INBOX".into(),
                    u: "41".into()
                }
            )
        );
        assert_eq!(ic.message_ref(&m).unwrap().1.u, "41");
        assert!(ic.message_ref(&t).is_err(), "a thread isn't a message");
        // Moved, the thread is the same conversation, listed in its new mailbox.
        let archived = Mail::moved_id(&t, "archive").unwrap();
        let (_, r) = ic.thread_ref(&archived).unwrap();
        assert_eq!((r.f.as_str(), r.t.as_str()), ("Archive", "a/b:c#d"));
        assert_eq!(
            Mail::moved_id(&archived, "inbox").map(|i| ic.thread_ref(&i).unwrap().1.f),
            Some("INBOX".into())
        );
        assert_eq!(Mail::moved_id(&t, "sent"), None, "threads are not moved to Sent");
        assert_eq!(Mail::moved_id("draft:7", "archive"), None);
    }

    #[test]
    fn send_from_addresses_follow_the_apps_rules() {
        let account = json!({
            "emailId": "ann", "fullName": "",
            "supportedDomains": [{ "domain": "icloud.com", "allowSendFrom": true }, { "domain": "me.com", "allowSendFrom": false }],
            "aliases": [{ "emailId": "ann.work", "isActive": true, "fullName": "Ann at Work", "supportedDomains": [{ "domain": "icloud.com", "allowSendFrom": true }] },
                        { "emailId": "old", "isActive": false, "supportedDomains": [{ "domain": "icloud.com", "allowSendFrom": true }] }],
            "customDomains": [{ "emailId": "hi", "domain": "ann.example", "allowSendFrom": true }]
        });
        let own = own_addresses(&account, "Ann Example").unwrap();
        let shown: Vec<String> = own.iter().map(Address::formatted).collect();
        assert_eq!(
            shown,
            [
                "Ann Example <ann@icloud.com>",
                "Ann at Work <ann.work@icloud.com>",
                "Ann Example <hi@ann.example>"
            ]
        );
        let only_me_com =
            json!({ "emailId": "ann", "supportedDomains": [{ "domain": "icloud.com" }, { "domain": "me.com" }] });
        assert_eq!(
            own_addresses(&only_me_com, "")
                .unwrap()
                .iter()
                .map(|a| a.email.as_str())
                .collect::<Vec<_>>(),
            ["ann@icloud.com"],
            "none may send: the primary icloud.com one"
        );
        assert!(own_addresses(&json!({}), "").is_none());
    }
}
