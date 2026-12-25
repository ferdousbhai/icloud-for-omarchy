//! The built `icloud mail` against a fake of iCloud Mail's web services (`mail/tests/support`), through
//! icloud-session's mock mode: no D-Bus, no Apple account, a scratch home, and a stand-in `xdg-open` that only
//! records what it was asked to open. The iCloud Mail tests of cloudmail v0.9.0 `crates/cloudmail/tests/cli.rs`.

#[path = "../../mail/tests/support/mod.rs"]
mod support;

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use icloud_app::testing::{code, envelope, failure, stderr, stdout, write_script};
use serde_json::{Value, json};
use support::{FMessage, FakeMail};

const BIN: &str = env!("CARGO_BIN_EXE_icloud");
const T0: i64 = 1_790_000_000_000;
const HOUR: i64 = 3_600_000;

/// Bob's lunch conversation (his message, your reply in Sent, his answer with a PDF), a newsletter, an offer
/// and an archived receipt.
fn messages() -> Vec<FMessage> {
    let bob = "Bob Lee <bob@example.com>";
    let mut reply = FMessage::new(
        "11",
        "Sent Messages",
        "t-lunch",
        "Ann Example <ann@icloud.com>",
        "Re: Lunch?",
        T0 + HOUR,
    );
    reply.to = vec![bob.into()];
    let mut answer = FMessage::new("12", "INBOX", "t-lunch", bob, "Re: Lunch?", T0 + 2 * HOUR);
    answer.seen = false;
    answer.html = Some("<p>See the <b>menu</b>.</p>".into());
    answer.attachment = Some((
        "3".into(),
        "menu.pdf".into(),
        "application/pdf".into(),
        b"%PDF-1.4 fake".to_vec(),
    ));
    answer.references = "<10.t-lunch@example.com> <11.t-lunch@example.com>".into();
    let mut news = FMessage::new(
        "20",
        "INBOX",
        "t-news",
        "News <news@example.org>",
        "Weekly news",
        T0 + 3 * HOUR,
    );
    news.seen = false;
    vec![
        FMessage::new("10", "INBOX", "t-lunch", bob, "Lunch?", T0),
        reply,
        answer,
        news,
        FMessage::new(
            "30",
            "INBOX",
            "t-offer",
            "Offers <offers@example.net>",
            "Win big",
            T0 + 4 * HOUR,
        ),
        FMessage::new(
            "50",
            "Archive",
            "t-receipt",
            "Shop <shop@example.com>",
            "Your receipt",
            T0 - HOUR,
        ),
    ]
}

struct Home {
    mail: FakeMail,
    dir: icloud_session::temp::TempDir,
}

fn home() -> Home {
    let dir = icloud_session::temp::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // The stand-in for the desktop's opener: what it was asked to open, a line each.
    write_script(
        &bin.join("xdg-open"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\n",
            dir.path().join("opened.log").display()
        ),
    );
    Home {
        mail: support::icloud_mail(messages()),
        dir,
    }
}

impl Home {
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// The command as a test runs it: icloud-session's mock mode sending every request to the fake, a home and
    /// the XDG directories in the scratch directory, no session bus, stdin not a terminal, and a `PATH` that
    /// holds the stand-in `xdg-open` and nothing else.
    fn command(&self, args: &[&str]) -> Command {
        self.command_of(&[&["mail"], args].concat())
    }

    /// `icloud` itself with these arguments (`icloud open mail:<id>`), as [`Home::command`] runs `icloud mail`.
    fn command_of(&self, args: &[&str]) -> Command {
        let tmp = self.dir.path();
        let mut c = Command::new(BIN);
        c.args(args)
            .current_dir(tmp)
            .env_remove("GHOST_SOURCES")
            .env_remove("NO_COLOR")
            .env_remove("VISUAL")
            .env_remove("EDITOR")
            .env("ICLOUD_SESSION_MOCK", "1")
            .env("ICLOUD_SESSION_MOCK_URL", &self.mail.url)
            .env("HOME", tmp.join("home"))
            .env("XDG_DATA_HOME", tmp.join("xdg"))
            .env("XDG_RUNTIME_DIR", tmp.join("run"))
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus")
            .env("PATH", tmp.join("bin"))
            .env("TZ", "UTC")
            // No Mail window (the icloud package alone): `open` opens iCloud Mail on the web.
            .env("ICLOUD_MAIL_APP", tmp.join("no-window/icloud-mail-app"))
            .stdin(Stdio::null());
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// A run with `GHOST_SOURCES` naming the scratch directory's `sources.jsonl`.
    fn run_said(&self, args: &[&str]) -> Output {
        let out = self
            .command(args)
            .env("GHOST_SOURCES", self.path("sources.jsonl"))
            .output()
            .unwrap();
        assert_eq!(code(&out), 0, "{args:?}: {}", stderr(&out));
        out
    }

    /// What the commands said they showed.
    fn said(&self) -> Vec<Value> {
        std::fs::read_to_string(self.path("sources.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// The envelope of a run that worked.
    fn json(&self, args: &[&str]) -> Value {
        let out = self.run(args);
        assert_eq!(code(&out), 0, "{args:?}: {}", stderr(&out));
        let v = envelope(&out.stdout);
        assert_eq!(v["ok"], true, "{args:?}");
        assert!(v["summary"].is_string(), "{args:?}");
        v
    }

    /// The `error` of a run that failed (exit 1, nothing on stdout).
    fn fails(&self, args: &[&str], code: &str) -> Value {
        let out = self.run(args);
        let error = failure(&out)["error"].clone();
        assert_eq!(error["code"], code, "{args:?}: {error}");
        error
    }

    fn opened(&self) -> Vec<String> {
        std::fs::read_to_string(self.path("opened.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

fn ids(v: &Value) -> Vec<String> {
    v["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap().to_string())
        .collect()
}

fn subjects(v: &Value) -> Vec<String> {
    v["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["subject"].as_str().unwrap().to_string())
        .collect()
}

fn id_of(v: &Value, subject: &str) -> String {
    v["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["subject"] == subject)
        .unwrap_or_else(|| panic!("no {subject} in {v}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

/// A thread's ID as the command writes one, for a thread the fake does not have.
fn thread_id(folder: &str, thread: &str) -> String {
    let json = serde_json::to_vec(&json!({ "f": folder, "t": thread })).unwrap();
    format!("t{}", icloud_session::base64::encode_url_safe_no_pad(json))
}

#[test]
fn the_mailboxes_are_listed_newest_first() {
    let h = home();
    let v = h.json(&["list"]);
    assert_eq!(subjects(&v), ["Win big", "Weekly news", "Lunch?"]);
    assert_eq!(v["summary"], "3 threads in inbox");
    assert_eq!(v["meta"]["mailbox"], "inbox");
    assert!(v["meta"].get("next_page_token").is_none(), "{v}");
    let lunch = &v["data"][2];
    assert_eq!(lunch["from"], json!({ "name": "Bob Lee", "email": "bob@example.com" }));
    assert_eq!(
        (
            lunch["folder"].as_str(),
            lunch["unread"].as_bool(),
            lunch["has_attachments"].as_bool(),
            lunch["last_at"].as_i64(),
            lunch["snippet"].as_str(),
        ),
        (
            Some("inbox"),
            Some(true),
            Some(true),
            Some(T0 + 2 * HOUR),
            Some("Text of Re: Lunch?")
        )
    );
    assert!(lunch["id"].as_str().unwrap().starts_with('t'), "{lunch}");
    assert!(lunch.get("account").is_none(), "there is one account: {lunch}");
    // As the web app asks: the mailbox by its full path, and no sync state.
    let asked = h.mail.log("/mailws2/v1/thread/search").pop().unwrap();
    assert_eq!(
        asked.body["sessionHeaders"],
        json!({ "folder": "INBOX", "modseq": null, "threadmodseq": null, "condstore": 1, "qresync": 1, "threadmode": 1 })
    );
    assert_eq!(asked.body["responseType"], "THREAD_DIGEST");
    assert_eq!(asked.content_type, "application/json");
    assert_eq!(asked.accept, "application/json");
    assert_eq!(asked.origin, "https://www.icloud.com");
    for param in ["clientBuildNumber", "clientMasteringNumber", "clientId", "dsid"] {
        assert!(asked.query.contains_key(param), "{param}: {:?}", asked.query);
    }

    // A page, and where the next one starts.
    let v = h.json(&["list", "--limit", "2"]);
    assert_eq!(subjects(&v), ["Win big", "Weekly news"]);
    assert_eq!(v["meta"]["next_page_token"], format!("b{}", T0 + 3 * HOUR));
    let next = (T0 + 3 * HOUR).to_string();
    assert_eq!(subjects(&h.json(&["list", "-n", "2", "--before", &next])), ["Lunch?"]);
    let token = v["meta"]["next_page_token"].as_str().unwrap();
    let after = h.json(&["list", "-n", "2", "--page-token", token]);
    assert_eq!(subjects(&after), ["Lunch?"]);
    assert!(after["meta"].get("next_page_token").is_none(), "the last page: {after}");
    assert_eq!(
        subjects(&h.json(&["list", "-n", "1", "--all"])),
        ["Win big", "Weekly news", "Lunch?"]
    );
    h.fails(&["list", "--page-token", "o3"], "usage");
    assert_eq!(subjects(&h.json(&["list", "--since", &next])), ["Win big"]);
    assert_eq!(subjects(&h.json(&["list", "--unread"])), ["Weekly news", "Lunch?"]);

    assert_eq!(subjects(&h.json(&["list", "--mailbox", "archive"])), ["Your receipt"]);
    assert_eq!(subjects(&h.json(&["list", "--mailbox", "sent"])), ["Lunch?"]);
    assert_eq!(
        h.mail.log("/thread/search").pop().unwrap().body["sessionHeaders"]["folder"],
        "Sent Messages"
    );
    assert_eq!(subjects(&h.json(&["list", "--mailbox", "archive"])), ["Your receipt"]);
    let all = h.json(&["list", "--mailbox", "all"]);
    let mut folders: Vec<&str> = all["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["folder"].as_str().unwrap())
        .collect();
    folders.sort();
    folders.dedup();
    assert_eq!(folders, ["archive", "inbox", "sent"]);

    // The output modes.
    let listed = ids(&h.json(&["list"]));
    assert_eq!(
        stdout(&h.run(&["list", "--ids-only"])),
        format!("{}\n", listed.join("\n"))
    );
    assert_eq!(stdout(&h.run(&["list", "--count"])), "3\n");
    let quiet: Value = serde_json::from_slice(&h.run(&["list", "--quiet"]).stdout).unwrap();
    assert_eq!(quiet.as_array().map(Vec::len), Some(3), "only the data: {quiet}");
    let text = stdout(&h.run(&["list", "--styled"]));
    assert!(text.contains("Weekly news") && text.contains("Bob Lee"), "{text}");
    assert!(!text.contains('\u{1b}'), "no colour into a pipe: {text:?}");
}

#[test]
fn threads_are_read_and_replied_to_like_the_web_app() {
    let h = home();
    let id = id_of(&h.json(&["list"]), "Lunch?");
    let v = h.json(&["show", &id, "--html"]);
    let msgs = v["data"]["messages"].as_array().unwrap();
    assert_eq!(
        msgs.iter()
            .map(|m| m["outgoing"].as_bool().unwrap())
            .collect::<Vec<_>>(),
        [false, true, false],
        "your reply from Sent Messages in between"
    );
    assert_eq!(msgs[2]["html"], "<p>See the <b>menu</b>.</p>");
    assert_eq!(v["data"]["thread"]["id"], id.as_str());
    assert_eq!(v["data"]["thread"]["to_address"], "ann@icloud.com");
    let message_id = msgs[0]["id"].as_str().unwrap().to_string();
    assert!(message_id.starts_with(&format!("{id}/m")), "{message_id}");
    assert_eq!(msgs[0]["thread_id"], id.as_str());
    let att = msgs[2]["attachments"][0].clone();
    assert_eq!(
        (
            att["filename"].as_str(),
            att["mime_type"].as_str(),
            att["size"].as_i64()
        ),
        (Some("menu.pdf"), Some("application/pdf"), Some(13))
    );
    let attachment_id = att["id"].as_str().unwrap().to_string();
    assert!(attachment_id.starts_with('a'), "{attachment_id}");
    assert!(
        h.mail
            .log("/message/get")
            .iter()
            .all(|r| r.body["dontMarkAsRead"] == true),
        "reading never marks read"
    );
    assert!(!h.mail.seen("12"), "`thread read` leaves it unread");

    // Without --html the text alone, and whether there was markup.
    let v = h.json(&["show", &id]);
    let last = &v["data"]["messages"][2];
    assert!(last.get("html").is_none(), "{last}");
    assert_eq!(
        (last["has_html"].as_bool(), last["text"].as_str()),
        (Some(true), Some("Text of Re: Lunch?"))
    );
    assert_eq!(v["summary"], "Lunch? · Bob Lee · 3 messages");
    let listed = stdout(&h.run(&["show", &id, "--ids-only"]));
    assert_eq!(listed.lines().count(), 3, "the messages' IDs: {listed}");
    assert_eq!(listed.lines().next(), Some(message_id.as_str()));
    assert_eq!(stdout(&h.run(&["show", &id, "--count"])), "3\n");
    let text = stdout(&h.run(&["show", &id, "--styled"]));
    assert!(text.contains("Lunch?") && text.contains("menu.pdf"), "{text}");
    // Marked read only when asked.
    h.json(&["edit", &id, "--read"]);
    assert!(h.mail.seen("12"));

    // The thread's files, and one saved: to stdout, to a named file, into a directory.
    let v = h.json(&["attachment", "list", &id]);
    assert_eq!(v["data"][0]["attachment"], att);
    assert_eq!(v["data"][0]["message_id"], msgs[2]["id"]);
    assert_eq!(v["summary"], "1 attachment in Lunch?");
    assert_eq!(
        stdout(&h.run(&["attachment", "list", &id, "--ids-only"])),
        format!("{attachment_id}\n")
    );
    let o = h.run(&["attachment", "export", &attachment_id, "-o", "-"]);
    assert_eq!(o.stdout, b"%PDF-1.4 fake", "{}", stderr(&o));
    let part = h.mail.log("/message/part").pop().unwrap();
    assert_eq!(
        (
            part.method.as_str(),
            part.query["guid"].as_str(),
            part.query["type"].as_str(),
            part.query["name"].as_str()
        ),
        ("GET", "messagepart:INBOX/12-3", "application/pdf", "menu.pdf")
    );
    let v = h.json(&["attachment", "export", &attachment_id]);
    assert_eq!(
        (
            v["data"]["path"].as_str(),
            v["data"]["size"].as_i64(),
            v["data"]["content_type"].as_str()
        ),
        (Some("menu.pdf"), Some(13), Some("application/pdf"))
    );
    assert_eq!(std::fs::read(h.path("menu.pdf")).unwrap(), b"%PDF-1.4 fake");
    // A name the sender chose never replaces a file.
    let dir = format!("{}/", h.dir.path().display());
    let v = h.json(&["attachment", "export", &attachment_id, "-o", &dir]);
    assert!(v["data"]["path"].as_str().unwrap().ends_with("menu (1).pdf"), "{v}");

    // The message as it was sent.
    let o = h.run(&["export", &message_id]);
    assert!(stdout(&o).contains("Text of Lunch?"), "{}", stderr(&o));
    let download = h.mail.log("/message/download").pop().unwrap();
    assert_eq!(
        (download.query["guid"].as_str(), download.query["dsid"].as_str()),
        ("message:INBOX/10", "mock")
    );
    let v = h.json(&["export", &message_id, "-o", "first.eml"]);
    assert_eq!(v["data"]["path"], "first.eml");
    assert!(
        std::fs::read_to_string(h.path("first.eml"))
            .unwrap()
            .contains("Subject: Lunch?")
    );

    // A reply shown first, then sent: saved as the app saves a draft, then `draft/send`.
    let v = h.json(&["reply", &id, "-m", "Friday it is", "--dry-run"]);
    assert_eq!(v["data"]["dry_run"], true);
    let request = &v["data"]["request"];
    assert_eq!(request["to"], json!(["Bob Lee <bob@example.com>"]));
    assert_eq!(request["subject"], "Re: Lunch?");
    assert_eq!(request["from"], "ann@icloud.com");
    assert_eq!(request["reply_to_message_id"], msgs[2]["id"]);
    assert!(
        request["text"].as_str().unwrap().starts_with("Friday it is\n\nOn "),
        "{request}"
    );
    assert!(request["text"].as_str().unwrap().contains("> Text of Re: Lunch?"));
    assert!(h.mail.log("/message/savedraft").is_empty(), "a dry run sends nothing");

    let v = h.json(&["reply", &id, "--no-quote", "-m", "Friday it is", "--yes"]);
    assert_eq!(v["data"]["thread_id"], id.as_str());
    assert_eq!(v["summary"], "Sent \"Re: Lunch?\" to Bob Lee <bob@example.com>");
    {
        let st = h.mail.state.lock().unwrap();
        let d = &st.drafts[0];
        assert_eq!(
            d["from"], "Mock User <ann@icloud.com>",
            "named by icloud-session's full name, as Mail names you"
        );
        assert_eq!(d["to"], json!(["Bob Lee <bob@example.com>"]));
        assert_eq!(d["headerInReplyTo"], "<12.t-lunch@example.com>");
        assert_eq!(
            d["headerReferences"],
            "<10.t-lunch@example.com> <11.t-lunch@example.com> <12.t-lunch@example.com>"
        );
        assert_eq!(
            (d["subject"].as_str(), d["textBody"].as_str()),
            (Some("Re: Lunch?"), Some("Friday it is"))
        );
        assert_eq!(st.sent.len(), 1, "sent by draft/send of Drafts/<uid>");
    }
    assert_eq!(
        h.mail.log("/draft/send").pop().unwrap().body["messageGuid"],
        "Drafts/77"
    );
    h.fails(
        &["reply", &id, "--from", "someone@example.com", "-m", "x", "--yes"],
        "usage",
    );
    h.fails(&["reply", &id, "--yes"], "usage");

    // A new message from another address of yours, with a file.
    std::fs::write(h.path("plan.txt"), "the plan").unwrap();
    let compose = [
        "send",
        "--from",
        "hi@ann.example",
        "--to",
        "carol@example.com",
        "--bcc",
        "dave@example.com",
        "--subject",
        "Plan",
        "-m",
        "Attached.",
        "--attach",
        "plan.txt",
        "--yes",
    ];
    let e = h.fails(&compose[..compose.len() - 1], "usage");
    assert!(e["message"].as_str().unwrap().contains("asks before it sends"), "{e}");
    let v = h.json(&[&compose[..compose.len() - 1], &["--dry-run"]].concat());
    assert_eq!(
        v["data"]["request"]["attachments"],
        json!([{ "filename": "plan.txt", "mime_type": "text/plain", "size": 8 }])
    );
    assert_eq!(h.mail.state.lock().unwrap().uploads.len(), 0);
    let v = h.json(&compose);
    assert_eq!(v["data"], json!({ "thread_id": null }));
    assert_eq!(v["summary"], "Sent \"Plan\" to carol@example.com with 1 attachment");
    {
        let st = h.mail.state.lock().unwrap();
        let (q, bytes) = &st.uploads[0];
        assert_eq!(
            (
                q["X-name"].as_str(),
                q["X-type"].as_str(),
                q["X-size"].as_str(),
                bytes.as_slice()
            ),
            ("plan.txt", "text/plain", "8", &b"the plan"[..])
        );
        assert!(q["X-id"].starts_with("icloud-mail-"), "{q:?}");
        let d = &st.drafts[1];
        assert_eq!(d["from"], "Ann at Home <hi@ann.example>");
        assert_eq!(
            (d["bcc"].clone(), d["attachments"][0]["guid"].clone()),
            (json!(["dave@example.com"]), json!("cachedpart:1"))
        );
        assert_eq!(st.sent.len(), 2);
    }
    let upload = h
        .mail
        .log("/message/part")
        .into_iter()
        .find(|r| r.method == "POST")
        .unwrap();
    assert_eq!(upload.content_type, "application/octet-stream");
    assert!(upload.query.contains_key("clientId"), "{:?}", upload.query);

    // What cannot be sent is refused before anything is asked of iCloud.
    let saves = h.mail.log("/message/savedraft").len();
    h.fails(&["send", "--to", "carol@example.com", "-s", "Plan", "--yes"], "usage");
    h.fails(
        &[
            "send",
            "--to",
            "carol@example.com",
            "-s",
            "Plan",
            "-m",
            "x",
            "--attach",
            "nope.txt",
            "--yes",
        ],
        "usage",
    );
    h.fails(
        &[
            "send",
            "--to",
            "carol@example.com",
            "-s",
            "Plan",
            "-m",
            "x",
            "--from",
            "bob@example.com",
            "--yes",
        ],
        "usage",
    );
    assert_eq!(h.mail.log("/message/savedraft").len(), saves);
}

#[test]
fn a_thread_is_forwarded_with_its_files() {
    let h = home();
    let id = id_of(&h.json(&["list"]), "Lunch?");
    let fwd = ["forward", id.as_str(), "--to", "carol@example.com", "-m", "See below."];
    let e = h.fails(&fwd, "usage");
    assert!(e["message"].as_str().unwrap().contains("asks before it sends"), "{e}");

    let v = h.json(&[&fwd[..], &["--dry-run"]].concat());
    let request = &v["data"]["request"];
    assert_eq!(request["to"], json!(["carol@example.com"]));
    assert_eq!(request["subject"], "Fwd: Re: Lunch?");
    assert_eq!(request["reply_to_message_id"], Value::Null);
    let text = request["text"].as_str().unwrap();
    assert!(
        text.starts_with("See below.\n\n---------- Forwarded message ----------\n"),
        "{text}"
    );
    assert!(text.contains("From: Bob Lee <bob@example.com>\n"), "{text}");
    assert!(text.contains("Subject: Re: Lunch?\n"), "{text}");
    assert_eq!(
        request["attachments"],
        json!([{ "filename": "menu.pdf", "mime_type": "application/pdf", "size": 13 }])
    );
    assert!(h.mail.log("/message/savedraft").is_empty(), "a dry run sends nothing");
    let v = h.json(&[&fwd[..], &["--dry-run", "--no-attachments"]].concat());
    assert_eq!(v["data"]["request"].get("attachments"), None, "{v}");

    let v = h.json(&[&fwd[..], &["--yes"]].concat());
    assert_eq!(
        v["summary"],
        "Sent \"Fwd: Re: Lunch?\" to carol@example.com with 1 attachment"
    );
    {
        let st = h.mail.state.lock().unwrap();
        assert_eq!(st.uploads[0].1.as_slice(), &b"%PDF-1.4 fake"[..]);
        assert_eq!(st.sent.len(), 1);
    }

    // As a draft: saved, not sent.
    let v = h.json(&["draft", "add", "--forward", &id, "--to", "dan@example.com"]);
    assert_eq!(v["data"]["subject"], "Fwd: Re: Lunch?");
    assert!(
        v["summary"].as_str().unwrap().starts_with("Draft saved, not sent"),
        "{v}"
    );
    assert_eq!(h.mail.state.lock().unwrap().sent.len(), 1);
    h.fails(&["draft", "add", "--forward", &id, "--reply-to", &id], "usage");
    h.fails(&["forward", "tnonsense", "--to", "x@example.com", "--yes"], "not_found");
}

#[test]
fn threads_are_marked_and_moved() {
    let h = home();
    let id = id_of(&h.json(&["list"]), "Lunch?");
    let v = h.json(&["edit", &id, "--read"]);
    assert_eq!(v["data"], json!({ "done": [id], "failed": [] }));
    assert_eq!(v["summary"], "1 thread marked read");
    let flag = h.mail.log("/thread/flag");
    assert_eq!(
        (
            flag[0].body["method"].as_str(),
            flag[0].body["sessionHeaders"]["folder"].as_str()
        ),
        (Some("ADD"), Some("INBOX"))
    );
    assert!(h.mail.seen("12"));
    h.json(&["edit", &id, "--unread"]);
    assert!(!h.mail.seen("12"));
    assert_eq!(h.mail.log("/thread/flag")[1].body["method"], "REMOVE");

    h.json(&["edit", &id, "--mailbox", "archive"]);
    assert_eq!(
        (h.mail.folder_of("10"), h.mail.folder_of("12"), h.mail.folder_of("11")),
        ("Archive".into(), "Archive".into(), "Sent Messages".into()),
        "your reply stays in Sent"
    );
    let moved = h.mail.log("/thread/move").pop().unwrap();
    assert_eq!(
        (
            moved.body["moveMethod"].as_str(),
            moved.body["destFolder"].as_str(),
            moved.body["threadIds"].clone()
        ),
        (Some("MOVE"), Some("Archive"), json!(["t-lunch"]))
    );
    let archived = id_of(&h.json(&["list", "--mailbox", "archive"]), "Lunch?");
    assert_ne!(archived, id, "an ID names the mailbox the thread was listed in");
    h.json(&["edit", &archived, "--mailbox", "inbox"]);
    assert_eq!(h.mail.folder_of("12"), "INBOX");

    // Several at once: what failed is said beside what was done, and the exit is 1.
    let news = id_of(&h.json(&["list"]), "Weekly news");
    let o = h.run(&["edit", &news, "nonsense", "--read"]);
    assert_eq!(code(&o), 1);
    let v = envelope(&o.stdout);
    assert_eq!(v["data"]["done"], json!([news]));
    assert_eq!(v["data"]["failed"][0]["id"], "nonsense");
    assert_eq!(v["data"]["failed"][0]["error"]["code"], "not_found");
    h.fails(&["edit", "nonsense", "--read"], "not_found");
    h.fails(&["edit", "--mailbox", "archive"], "usage");

    // Deleting moves it to iCloud's Trash, where it can be restored for 30 days; where nobody can be asked it
    // needs --yes, and --dry-run moves nothing.
    let e = h.fails(&["delete", &id], "usage");
    assert!(e["hint"].as_str().unwrap().contains("--yes"), "{e}");
    let v = h.json(&["delete", &id, "--dry-run"]);
    assert_eq!(v["data"]["dry_run"], true);
    assert_eq!(h.mail.folder_of("12"), "INBOX");
    let v = h.json(&["delete", &id, "--yes"]);
    assert_eq!(v["summary"], "1 thread moved to the Trash");
    assert_eq!(h.mail.folder_of("12"), "Deleted Messages");
    h.json(&["delete", &news, "--yes"]);
    assert_eq!(h.mail.folder_of("20"), "Deleted Messages");
}

#[test]
fn bulk_edit_and_delete_batch_thread_ids_per_folder() {
    let h = home();
    let lunch = id_of(&h.json(&["list"]), "Lunch?");
    let news = id_of(&h.json(&["list"]), "Weekly news");

    let flags_before = h.mail.log("/thread/flag").len();
    let moves_before = h.mail.log("/thread/move").len();
    let v = h.json(&["edit", &lunch, &news, "--read", "--mailbox", "archive"]);
    assert_eq!(v["data"], json!({ "done": [lunch, news], "failed": [] }));
    let flags = h.mail.log("/thread/flag");
    let moves = h.mail.log("/thread/move");
    assert_eq!(flags.len(), flags_before + 1, "one batched thread/flag per folder");
    assert_eq!(moves.len(), moves_before + 1, "one batched thread/move per folder");
    assert_eq!(flags.last().unwrap().body["threadIds"], json!(["t-lunch", "t-news"]));
    assert_eq!(moves.last().unwrap().body["threadIds"], json!(["t-lunch", "t-news"]));

    // Bulk delete from Archive batches into one thread/move to Trash.
    let archived = h.json(&["list", "--mailbox", "archive"]);
    let a_lunch = id_of(&archived, "Lunch?");
    let a_news = id_of(&archived, "Weekly news");
    let moves_before = h.mail.log("/thread/move").len();
    let v = h.json(&["delete", &a_lunch, &a_news, "--yes"]);
    assert_eq!(v["data"], json!({ "done": [a_lunch, a_news], "failed": [] }));
    let moves = h.mail.log("/thread/move");
    assert_eq!(moves.len(), moves_before + 1, "one batched delete per folder");
    assert_eq!(moves.last().unwrap().body["destFolder"], "Deleted Messages");
    assert_eq!(moves.last().unwrap().body["threadIds"], json!(["t-lunch", "t-news"]));
}

#[test]
fn what_is_not_there_and_a_failing_icloud_are_told_apart() {
    let h = home();
    let lunch = id_of(&h.json(&["list"]), "Lunch?");
    let gone = thread_id("INBOX", "t-gone");
    let e = h.fails(&["show", &gone], "not_found");
    assert_eq!(e["message"], format!("no thread {gone}"));
    assert!(e["hint"].as_str().unwrap().contains("icloud mail list"), "{e}");
    h.fails(&["show", "nonsense"], "not_found");
    h.fails(&["attachment", "list", &gone], "not_found");
    h.fails(&["attachment", "export", "nonsense"], "not_found");
    // A thread's ID where a message's is wanted.
    let e = h.fails(&["export", &lunch], "usage");
    assert!(e["message"].as_str().unwrap().contains("not a message"), "{e}");
    h.fails(&["reply", &gone, "-m", "x", "--yes"], "not_found");
    h.fails(&["draft", "show", "draft:404"], "not_found");
    h.fails(&["draft", "show", "nonsense"], "not_found");
    h.fails(&["draft", "send", "draft:404", "--yes"], "not_found");
    h.fails(&["draft", "edit", "draft:404", "-s", "x"], "not_found");
    h.fails(&["draft", "delete", "draft:404", "--yes"], "not_found");

    // An answer that is not what the web app is given.
    h.mail.state.lock().unwrap().garbage = true;
    let e = h.fails(&["list"], "bad_response");
    assert!(e["message"].as_str().unwrap().contains("doesn't understand"), "{e}");
    h.fails(&["address", "list"], "bad_response");
    h.mail.state.lock().unwrap().garbage = false;

    // iCloud refusing the request, and having trouble.
    h.mail.state.lock().unwrap().status = Some(400);
    let e = h.fails(&["show", &lunch], "http");
    assert!(e["message"].as_str().unwrap().contains("HTTP 400"), "{e}");
    h.mail.state.lock().unwrap().status = Some(503);
    let e = h.fails(&["search", "lunch"], "http");
    assert!(e["hint"].is_string(), "{e}");

    // Apple says the session ended: every command that asks iCloud says to sign in.
    h.mail.state.lock().unwrap().status = Some(421);
    for args in [
        &["list"][..],
        &["list", "--mailbox", "archive"],
        &["list", "--mailbox", "sent"],
        &["list"],
        &["search", "lunch"],
        &["show", &lunch],
        &["edit", &lunch, "--read"],
        &["edit", &lunch, "--mailbox", "archive"],
        &["delete", &lunch, "--yes"],
        &["send", "--to", "bob@example.com", "-s", "Hi", "-m", "x", "--yes"],
        &["reply", &lunch, "-m", "x", "--yes"],
        &["draft", "list"],
        &["draft", "show", "draft:77"],
        &["draft", "add", "--to", "bob@example.com", "-m", "x"],
        &["draft", "send", "draft:77", "--yes"],
        &["draft", "delete", "draft:77", "--yes"],
        &["attachment", "list", &lunch],
        &["address", "list"],
        &["watch", "--max-polls", "1"],
    ] {
        let e = h.fails(args, "sign_in_required");
        assert!(
            e["hint"].as_str().unwrap().contains("icloud auth sign-in"),
            "{args:?}: {e}"
        );
    }
    // In text mode the same on stderr, as lines.
    let o = h.run(&["list", "--styled"]);
    assert_eq!(code(&o), 1);
    assert!(o.stdout.is_empty());
    assert!(stderr(&o).starts_with("error: "), "{}", stderr(&o));
    h.mail.state.lock().unwrap().status = None;

    // Nothing answering at all.
    let mut dead = h.command(&["list"]);
    dead.env("ICLOUD_SESSION_MOCK_URL", "http://127.0.0.1:9");
    let e = failure(&dead.output().unwrap())["error"].clone();
    assert_eq!(e["code"], "offline", "{e}");
}

#[test]
fn search_asks_a_field_at_a_time() {
    let h = home();
    let found = |args: &[&str]| {
        let v = h.json(&[&["search"], args].concat());
        let mut list: Vec<String> = v["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                format!(
                    "{} in {}",
                    t["subject"].as_str().unwrap(),
                    t["folder"].as_str().unwrap()
                )
            })
            .collect();
        list.sort();
        (list, v)
    };
    let asked = |from: usize| -> Vec<(String, String, String)> {
        h.mail.log("/mailws2/v1/thread/search")[from..]
            .iter()
            .filter_map(|r| {
                Some((
                    r.body["sessionHeaders"]["folder"].as_str()?.to_string(),
                    r.body["searchType"].as_str()?.to_string(),
                    r.body["searchText"].as_str()?.to_string(),
                ))
            })
            .collect()
    };

    // Words, anywhere.
    let (list, v) = found(&["lunch"]);
    assert_eq!(list, ["Lunch? in inbox", "Lunch? in sent"]);
    assert_eq!(v["meta"]["query"], "lunch");
    assert_eq!(v["summary"], "2 threads matching \"lunch\"");
    assert!(asked(0).contains(&("INBOX".into(), "anyfield".into(), "lunch".into())));

    // A sender and words in the subject: a request each, and a thread both found.
    let start = h.mail.log("/mailws2/v1/thread/search").len();
    let (list, v) = found(&["--from", "shop", "--subject", "receipt"]);
    assert_eq!(list, ["Your receipt in archive"]);
    assert_eq!(
        v["meta"]["refinements"],
        json!({ "from": "shop", "subject": "receipt" })
    );
    let requests = asked(start);
    assert!(
        requests.contains(&("Archive".into(), "from".into(), "shop".into())),
        "{requests:?}"
    );
    assert!(
        requests.contains(&("Archive".into(), "subject".into(), "receipt".into())),
        "{requests:?}"
    );
    assert_eq!(found(&["--from", "bob", "--subject", "receipt"]).0, [] as [&str; 0]);

    // A recipient, in one mailbox.
    let start = h.mail.log("/mailws2/v1/thread/search").len();
    assert_eq!(found(&["--to", "bob", "--in", "sent"]).0, ["Lunch? in sent"]);
    assert_eq!(
        asked(start),
        [("Sent Messages".to_string(), "recipient".to_string(), "bob".to_string())]
    );

    // One of several words, less what other words find.
    assert_eq!(
        found(&["--any", "news receipt"]).0,
        ["Weekly news in inbox", "Your receipt in archive"]
    );
    assert_eq!(
        found(&["--any", "news receipt", "--none", "weekly"]).0,
        ["Your receipt in archive"]
    );

    // The kind of a file is read from the thread's parts; a time is the service's own.
    let read = h.mail.log("/mailws2/v1/thread/get").len();
    assert_eq!(
        found(&["lunch", "--attachment", "pdfs", "--in", "inbox"]).0,
        ["Lunch? in inbox"]
    );
    assert!(h.mail.log("/mailws2/v1/thread/get").len() > read);
    assert_eq!(
        found(&["lunch", "--attachment", "images", "--in", "inbox"]).0,
        [] as [&str; 0]
    );
    assert_eq!(found(&["--attachment", "any", "--in", "inbox"]).0, ["Lunch? in inbox"]);
    let (list, v) = found(&[
        "--in",
        "archive",
        "--since",
        &(T0 - 2 * HOUR).to_string(),
        "--before",
        &T0.to_string(),
    ]);
    assert_eq!(list, ["Your receipt in archive"]);
    let last = h.mail.log("/mailws2/v1/thread/search").pop().unwrap();
    assert_eq!(
        (last.body["since"].as_i64(), last.body["before"].as_i64()),
        (Some(T0 - 2 * HOUR), Some(T0))
    );
    assert!(v["meta"].get("notes").is_none(), "{v}");
    // What the service cannot hold to is said.
    let (_, v) = found(&["--exact", "weekly news"]);
    assert!(
        v["summary"]
            .as_str()
            .unwrap()
            .contains("iCloud Mail finds the words of --exact in any order"),
        "{v}"
    );
    assert!(v["meta"]["notes"][0].is_string(), "{v}");

    // The output modes, and what is no search.
    let listed = ids(&h.json(&["search", "lunch"]));
    assert_eq!(
        stdout(&h.run(&["search", "lunch", "--ids-only"])),
        format!("{}\n", listed.join("\n"))
    );
    assert_eq!(stdout(&h.run(&["search", "lunch", "--count"])), "2\n");
    let asks = h.mail.log("/thread/search").len();
    h.fails(&["search"], "usage");
    h.fails(&["search", "--date", "yesterday"], "usage");
    h.fails(&["search", "x", "--in", "trash"], "usage");
    assert_eq!(h.mail.log("/thread/search").len(), asks);
}

#[test]
fn list_and_search_page_past_200_threads() {
    let h = home();
    {
        let mut st = h.mail.state.lock().unwrap();
        st.messages.clear();
        // 260 INBOX threads; threads 250..=260 are older than the newest 200.
        // Put a timestamp tie across the 200th-thread boundary (i = 60 and i = 61).
        for i in 1..=260i64 {
            let from = if i == 3 || i == 6 {
                "Bob Lee <bob@example.com>"
            } else {
                "Alice <alice@example.com>"
            };
            let date = if i == 60 { T0 + 61 * 1000 } else { T0 + i * 1000 };
            let mut m = FMessage::new(
                &format!("{}", 1000 + i),
                "INBOX",
                &format!("t-{i:03}"),
                from,
                &format!("Invoice {i:03}"),
                date,
            );
            m.text = if i >= 55 || i == 6 {
                format!("invoice body spam {i}")
            } else if i == 2 {
                "rareword body".into()
            } else {
                format!("invoice body clean {i}")
            };
            if i == 3 || i == 6 {
                m.attachment = Some((
                    "3".into(),
                    "bill.pdf".into(),
                    "application/pdf".into(),
                    b"%PDF-1.4".to_vec(),
                ));
            }
            st.messages.push(m);
        }
    }

    // `list --limit 250` pages past 200 without requiring --all.
    let v = h.json(&["list", "--limit", "250"]);
    assert_eq!(ids(&v).len(), 250);
    let token = v["meta"]["next_page_token"].as_str().unwrap().to_string();
    let rest = h.json(&["list", "--limit", "250", "--page-token", &token]);
    assert_eq!(ids(&rest).len(), 10);
    assert!(rest["meta"].get("next_page_token").is_none());
    // Requesting more than total returns everything with no next token.
    let all = h.json(&["list", "--limit", "300"]);
    assert_eq!(ids(&all).len(), 260);
    assert!(all["meta"].get("next_page_token").is_none());

    // Single-term search pages past 200 with --limit, --page-token, and --all.
    let v = h.json(&["search", "invoice", "--in", "inbox", "--limit", "250"]);
    assert_eq!(ids(&v).len(), 250);
    assert_eq!(v["meta"]["next_page_token"], "o250");
    let page2 = h.json(&[
        "search",
        "invoice",
        "--in",
        "inbox",
        "--limit",
        "250",
        "--page-token",
        "o250",
    ]);
    assert_eq!(ids(&page2).len(), 10);
    assert!(page2["meta"].get("next_page_token").is_none());
    let all = h.json(&["search", "invoice", "--in", "inbox", "--all"]);
    assert_eq!(ids(&all).len(), 260);

    // Multi-term intersection finds older matches past the newest 200 threads.
    let v = h.json(&["search", "invoice", "--from", "bob", "--in", "inbox"]);
    assert_eq!(subjects(&v), ["Invoice 006", "Invoice 003"]);
    assert!(v["meta"].get("notes").is_none(), "{v}");

    // --none excludes matches past the newest 200 matching threads without a truncation note.
    let v = h.json(&["search", "invoice", "--from", "bob", "--none", "spam", "--in", "inbox"]);
    assert_eq!(subjects(&v), ["Invoice 003"]);
    assert!(v["meta"].get("notes").is_none(), "{v}");

    // --attachment pdfs pages past 200 to find older PDF matches.
    let v = h.json(&["search", "invoice", "--attachment", "pdfs", "--in", "inbox"]);
    assert_eq!(subjects(&v), ["Invoice 006", "Invoice 003"]);

    // --any pages past 200 too.
    let v = h.json(&["search", "--any", "clean rareword", "--in", "inbox"]);
    assert_eq!(ids(&v).len(), 20);
    assert_eq!(v["meta"]["next_page_token"], "o20");
    let v = h.json(&["search", "--any", "invoice rareword", "--in", "inbox", "--all"]);
    assert_eq!(ids(&v).len(), 260);
}

#[test]
fn drafts_page_past_50_with_previews_and_answered_threads() {
    let h = home();
    {
        let mut st = h.mail.state.lock().unwrap();
        // Seed 120 drafts in Drafts (3 pages of 50), with a timestamp tie at the 50/51 boundary
        // and reply drafts beyond #50 referencing an Inbox conversation ("t-lunch").
        for i in 1..=120i64 {
            let date = if i == 70 { T0 + 71 * 1000 } else { T0 + i * 1000 };
            let thread = if i == 5 {
                "t-lunch".to_string()
            } else {
                format!("draft-thread-{i}")
            };
            let mut m = FMessage::new(
                &format!("{}", 2000 + i),
                "Drafts",
                &thread,
                "Ann Example <ann@icloud.com>",
                &format!("Draft {i:03}"),
                date,
            );
            m.to = vec!["Bob Lee <bob@example.com>".into()];
            m.text = format!("Preview body {i:03}");
            st.messages.push(m);
        }
    }

    // --limit 120 returns all 120 drafts, newest first, including previews and thread_id past #50.
    let v = h.json(&["draft", "list", "--limit", "120"]);
    assert_eq!(ids(&v).len(), 120);
    assert!(v["meta"].get("next_page_token").is_none());
    let oldest = v["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["subject"] == "Draft 005")
        .expect("older draft #5 must be present");
    assert_eq!(oldest["snippet"], "Preview body 005");
    assert!(
        oldest["thread_id"].as_str().is_some_and(|t| t.starts_with('t')),
        "reply draft beyond 50 keeps answered thread_id: {oldest}"
    );

    // Paging with --limit 60 and --page-token o60 reaches all 120 drafts.
    let p1 = h.json(&["draft", "list", "--limit", "60"]);
    assert_eq!(ids(&p1).len(), 60);
    assert_eq!(p1["meta"]["next_page_token"], "o60");
    let p2 = h.json(&["draft", "list", "--limit", "60", "--page-token", "o60"]);
    assert_eq!(ids(&p2).len(), 60);
    assert!(p2["meta"].get("next_page_token").is_none());
    let all = h.json(&["draft", "list", "--all"]);
    assert_eq!(ids(&all).len(), 120);

    // delete_draft checks sibling drafts past the 50-draft page boundary too.
    {
        let mut st = h.mail.state.lock().unwrap();
        for i in 1..=55i64 {
            let mut m = FMessage::new(
                &format!("{}", 3000 + i),
                "Drafts",
                "t-many-siblings",
                "Ann Example <ann@icloud.com>",
                &format!("Sibling {i}"),
                T0 + i * 1000,
            );
            m.to = vec!["Bob Lee <bob@example.com>".into()];
            st.messages.push(m);
        }
    }
    let e = h.fails(&["draft", "delete", "draft:3055", "--yes"], "usage");
    let msg = e["message"].as_str().unwrap();
    assert!(
        msg.contains("draft:3001") && msg.contains("deletes a conversation's drafts together"),
        "oldest sibling past 50 must be detected: {msg}"
    );
}

#[test]
fn drafts_are_in_the_drafts_mailbox_and_sent_only_when_asked() {
    let h = home();
    std::fs::write(h.path("report.pdf"), [0x25, 0x50, 0x44, 0x46, 0x00, 0xff, 0x10]).unwrap();

    // Saved as the web app saves one (`message/savedraft`), and not sent.
    let v = h.json(&[
        "draft",
        "add",
        "--from",
        "ann@icloud.com",
        "--to",
        "Bob Lee <bob@example.com>",
        "--subject",
        "Menu",
        "-m",
        "First go.",
        "--attach",
        "report.pdf",
    ]);
    let id = v["data"]["id"].as_str().unwrap().to_string();
    assert_eq!(id, "draft:77");
    assert_eq!(
        v["summary"],
        "Draft saved, not sent: \"Menu\" to Bob Lee with 1 attachment (draft:77)"
    );
    assert!(v["data"].get("account").is_none(), "{v}");
    assert_eq!(h.mail.log("/message/savedraft").len(), 1);
    assert!(h.mail.log("/draft/send").is_empty(), "nothing is sent");
    assert_eq!(h.mail.folder_of("77"), "Drafts");
    assert_eq!(stdout(&h.run(&["draft", "list", "--ids-only"])), "draft:77\n");
    assert_eq!(stdout(&h.run(&["draft", "list", "--count"])), "1\n");

    // Listed from the Drafts mailbox and read whole, with its file.
    let v = h.json(&["draft", "list"]);
    assert_eq!(ids(&v), ["draft:77"]);
    assert_eq!(v["summary"], "1 draft");
    assert_eq!(v["data"][0]["to"][0]["email"], "bob@example.com");
    assert_eq!(v["data"][0]["snippet"], "First go.");
    assert!(v["data"][0].get("text").is_none(), "a listing carries no whole text");
    let v = h.json(&["draft", "show", &id]);
    let d = &v["data"];
    assert_eq!(d["text"], "First go.");
    assert_eq!(d["subject"], "Menu");
    assert_eq!(d["thread_id"], Value::Null);
    assert_eq!(d["to"], json!([{ "name": "Bob Lee", "email": "bob@example.com" }]));
    let file = &d["attachments"][0];
    assert_eq!(
        (file["filename"].as_str(), file["size"].as_i64()),
        (Some("report.pdf"), Some(7))
    );
    h.json(&["attachment", "export", file["id"].as_str().unwrap(), "-o", "saved.pdf"]);
    assert_eq!(
        std::fs::read(h.path("saved.pdf")).unwrap(),
        [0x25, 0x50, 0x44, 0x46, 0x00, 0xff, 0x10]
    );
    let text = stdout(&h.run(&["draft", "show", &id, "--styled"]));
    assert!(
        text.contains("To: Bob Lee <bob@example.com>") && text.contains("First go.") && text.contains("report.pdf"),
        "{text}"
    );

    // A change saves the draft again in the old one's place: a new ID, the unnamed fields and the file kept.
    let v = h.json(&["draft", "edit", &id, "--subject", "Menu, final"]);
    assert_eq!(v["data"]["id"], "draft:78");
    assert!(v["summary"].as_str().unwrap().contains("its ID was draft:77"), "{v}");
    let saved = h.mail.log("/message/savedraft").pop().unwrap();
    assert_eq!(saved.body["draftGuid"], "Drafts/77");
    assert_eq!(saved.body["subject"], "Menu, final");
    assert_eq!(saved.body["textBody"], "First go.");
    assert_eq!(saved.body["to"], json!(["Bob Lee <bob@example.com>"]));
    assert_eq!(saved.body["attachments"][0]["name"], "report.pdf");
    assert_eq!(h.mail.folder_of("77"), "", "the old draft is gone");
    h.fails(&["draft", "show", &id], "not_found");
    let v = h.json(&["draft", "show", "draft:78"]);
    assert_eq!(v["data"]["attachments"][0]["filename"], "report.pdf");
    // A change that names nothing, or a file the draft has not, changes nothing.
    let saves = h.mail.log("/message/savedraft").len();
    h.fails(&["draft", "edit", "draft:78"], "usage");
    let e = h.fails(&["draft", "edit", "draft:78", "--detach", "nope.pdf"], "usage");
    assert!(e["hint"].as_str().unwrap().contains("report.pdf"), "{e}");
    assert_eq!(h.mail.log("/message/savedraft").len(), saves);

    // A reply's draft lies in the conversation it answers, and is not read as mail of that thread.
    let lunch = id_of(&h.json(&["list"]), "Lunch?");
    let v = h.json(&["draft", "add", "--reply-to", &lunch, "-m", "See you there."]);
    assert_eq!(v["data"]["id"], "draft:79");
    let saved = h.mail.log("/message/savedraft").pop().unwrap();
    assert_eq!(saved.body["headerInReplyTo"], "<12.t-lunch@example.com>");
    assert_eq!(saved.body["subject"], "Re: Lunch?");
    let v = h.json(&["draft", "show", "draft:79"]);
    assert!(v["data"]["thread_id"].as_str().unwrap().starts_with('t'), "{v}");
    assert!(v["data"]["text"].as_str().unwrap().starts_with("See you there.\n\nOn "));
    let read = h.json(&["show", &lunch]);
    assert_eq!(
        read["data"]["messages"].as_array().unwrap().len(),
        3,
        "the draft is no message of it"
    );
    // Its reply headers outlive a change.
    let v = h.json(&["draft", "edit", "draft:79", "-m", "See you at noon."]);
    assert_eq!(v["data"]["id"], "draft:80");
    let saved = h.mail.log("/message/savedraft").pop().unwrap();
    assert_eq!(saved.body["headerInReplyTo"], "<12.t-lunch@example.com>");
    assert!(
        saved.body["headerReferences"]
            .as_str()
            .unwrap()
            .ends_with("<12.t-lunch@example.com>")
    );

    // Sent by `draft/send`, only when asked, and not while nobody is named; then the draft is gone from Drafts.
    let v = h.json(&["draft", "add", "-s", "To nobody", "-m", "Soon."]);
    let unaddressed = v["data"]["id"].as_str().unwrap().to_string();
    let e = h.fails(&["draft", "send", &unaddressed, "--yes"], "usage");
    assert!(e["message"].as_str().unwrap().contains("no recipient"), "{e}");
    assert!(
        e["hint"]
            .as_str()
            .unwrap()
            .contains(&format!("icloud mail draft edit {unaddressed} --to")),
        "{e}"
    );
    assert!(h.mail.log("/draft/send").is_empty());
    let v = h.json(&["draft", "send", "draft:78", "--yes"]);
    assert_eq!(v["summary"], "Sent draft draft:78");
    assert_eq!(v["data"], json!({ "thread_id": null }));
    let sends = h.mail.log("/draft/send");
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].body["messageGuid"], "Drafts/78");
    assert_eq!(h.mail.state.lock().unwrap().sent[0]["subject"], "Menu, final");
    h.fails(&["draft", "send", "draft:78", "--yes"], "not_found");

    // Deleted to iCloud Mail's Trash: only with --yes where nobody can be asked.
    let e = h.fails(&["draft", "delete", "draft:80"], "usage");
    assert!(e["hint"].as_str().unwrap().contains("--yes"), "{e}");
    assert_eq!(h.mail.folder_of("80"), "Drafts");
    let v = h.json(&["draft", "delete", "draft:80", &unaddressed, "--yes"]);
    assert_eq!(v["data"]["done"], json!(["draft:80", unaddressed]));
    assert_eq!(v["summary"], "2 drafts deleted");
    assert_eq!(h.mail.folder_of("80"), "Deleted Messages");
    assert_eq!(
        h.mail.folder_of("12"),
        "INBOX",
        "the mail it answered stays where it was"
    );
    assert_eq!(h.json(&["draft", "list"])["summary"], "0 drafts");
    assert_eq!(h.mail.log("/draft/send").len(), 1);

    // iCloud moves a conversation's drafts together, so one of two in a conversation is not deleted alone: the
    // other, which was not named, would go with it.
    let first = h.json(&["draft", "add", "--reply-to", &lunch, "-m", "One."]);
    let second = h.json(&["draft", "add", "--reply-to", &lunch, "-m", "Two."]);
    let (first, second) = (
        first["data"]["id"].as_str().unwrap().to_string(),
        second["data"]["id"].as_str().unwrap().to_string(),
    );
    let moves = h.mail.log("/thread/move").len();
    let e = h.fails(&["draft", "delete", &first, "--yes"], "usage");
    let message = e["message"].as_str().unwrap();
    assert!(
        message.contains(&second) && message.contains("deletes a conversation's drafts together"),
        "{message}"
    );
    assert_eq!(h.mail.log("/thread/move").len(), moves, "nothing was moved");
    for id in [&first, &second] {
        assert_eq!(h.mail.folder_of(id.rsplit(':').next().unwrap()), "Drafts");
    }
}

/// A draft written in iCloud Mail: `htmlBody` goes back as it was unless a new text is given, and one that shows
/// a picture in its text is left to iCloud Mail.
#[test]
fn a_change_keeps_a_draft_s_formatting() {
    let h = home();
    let html = "<div>See the <b>menu</b>.</div>";
    {
        let mut st = h.mail.state.lock().unwrap();
        let mut written = FMessage::new(
            "60",
            "Drafts",
            "draft-thread-60",
            "Ann Example <ann@icloud.com>",
            "Menu",
            1_790_900_000_000,
        );
        written.to = vec!["Bob Lee <bob@example.com>".into()];
        written.text = "See the menu.".into();
        written.html = Some(html.into());
        let mut pictured = FMessage::new(
            "61",
            "Drafts",
            "draft-thread-61",
            "Ann Example <ann@icloud.com>",
            "Lake",
            1_790_900_001_000,
        );
        pictured.to = vec!["Bob Lee <bob@example.com>".into()];
        pictured.inline = Some("lake.png".into());
        st.messages.extend([written, pictured]);
    }
    let v = h.json(&["draft", "edit", "draft:60", "--subject", "Menu, final"]);
    let id = v["data"]["id"].as_str().unwrap().to_string();
    let saved = h.mail.log("/message/savedraft").pop().unwrap();
    assert_eq!(saved.body["subject"], "Menu, final");
    assert_eq!(saved.body["textBody"], "See the menu.");
    assert_eq!(saved.body["htmlBody"], html);

    h.json(&["draft", "edit", &id, "-m", "Plain now."]);
    let saved = h.mail.log("/message/savedraft").pop().unwrap();
    assert_eq!(saved.body["htmlBody"], "<div>Plain now.</div>");

    let saves = h.mail.log("/message/savedraft").len();
    let e = h.fails(&["draft", "edit", "draft:61", "--subject", "Lake, final"], "usage");
    let message = e["message"].as_str().unwrap();
    assert!(
        message.contains("lake.png") && message.contains("change it in iCloud Mail"),
        "{message}"
    );
    assert_eq!(h.mail.log("/message/savedraft").len(), saves, "nothing was saved");
    assert_eq!(h.mail.folder_of("61"), "Drafts");
}

#[test]
fn what_a_command_showed_is_said_and_every_said_id_is_one_open_takes() {
    let h = home();
    let lunch = id_of(&h.json(&["list"]), "Lunch?");
    assert!(h.said().is_empty(), "nothing is said where nobody asked");
    h.json(&[
        "draft",
        "add",
        "--to",
        "Bob Lee <bob@example.com>",
        "-s",
        "Menu",
        "-m",
        "First go.",
    ]);

    // The commands that list.
    h.run_said(&["list"]);
    let said = h.said();
    assert_eq!(said.len(), 3);
    assert_eq!(
        said[2],
        json!({ "app": "icloud", "id": format!("mail:{lunch}"), "how": "listed", "title": "Lunch?", "from": "Bob Lee",
            "at": T0 + 2 * HOUR, "text": "Text of Re: Lunch?" })
    );
    for (args, how) in [
        (&["list", "--mailbox", "archive"][..], "listed"),
        (&["list", "--mailbox", "sent"], "listed"),
        (&["list", "--mailbox", "all"], "listed"),
        (&["search", "receipt"], "listed"),
        (&["draft", "list"], "listed"),
        (&["show", &lunch], "read"),
        (&["draft", "show", "draft:77"], "read"),
    ] {
        let before = h.said().len();
        h.run_said(args);
        let said = h.said();
        assert!(said.len() > before, "{args:?} says what it showed");
        assert!(said[before..].iter().all(|l| l["how"] == how), "{args:?}");
    }
    let said = h.said();
    let draft = said
        .iter()
        .find(|l| l["id"] == "mail:draft:77" && l["how"] == "listed")
        .unwrap();
    assert_eq!(
        (draft["title"].as_str(), draft["from"].as_str(), draft["text"].as_str()),
        (Some("Menu"), Some("Draft to Bob Lee"), Some("First go."))
    );
    let read = said.iter().find(|l| l["how"] == "read").unwrap();
    assert_eq!(
        (read["id"].as_str(), read["title"].as_str()),
        (Some(format!("mail:{lunch}").as_str()), Some("Lunch?"))
    );

    // Those that send, change, move, delete or only name things say nothing.
    let before = said.len();
    let news = id_of(&h.json(&["list"]), "Weekly news");
    for args in [
        &["edit", &news, "--read"][..],
        &["edit", &news, "--unread"],
        &["edit", &news, "--mailbox", "archive"],
        &["attachment", "list", &lunch],
        &["address", "list"],
        &["send", "--to", "bob@example.com", "-s", "Hi", "-m", "x", "--yes"],
        &["reply", &lunch, "-m", "x", "--dry-run"],
        &["draft", "add", "-s", "Later", "-m", "x"],
        &["draft", "edit", "draft:77", "-s", "Menu, final"],
        &["draft", "send", "draft:80", "--yes"],
        &["draft", "delete", "draft:79", "--yes"],
        &["watch", "--max-polls", "1", "--since", "0"],
        &["open", &lunch],
    ] {
        h.run_said(args);
    }
    assert_eq!(h.said().len(), before, "{:?}", &h.said()[before..]);

    // Every ID said is one `icloud open` takes, as one argument, and the app's own `open` without its `mail:`:
    // iCloud Mail on the web, by the desktop's opener.
    let mut said_ids: Vec<String> = h.said().iter().map(|l| l["id"].as_str().unwrap().to_string()).collect();
    said_ids.sort();
    said_ids.dedup();
    assert!(said_ids.iter().all(|id| id.starts_with("mail:")), "{said_ids:?}");
    assert!(h.said().iter().all(|l| l["app"] == "icloud"));
    assert!(said_ids.iter().any(|id| id.starts_with("mail:draft:")), "{said_ids:?}");
    assert!(said_ids.iter().any(|id| id.starts_with("mail:t")), "{said_ids:?}");
    std::fs::remove_file(h.path("opened.log")).unwrap();
    let asked = h.mail.state.lock().unwrap().log.len();
    for said in &said_ids {
        let out = h.command_of(&["--json", "open", said]).output().unwrap();
        assert_eq!(code(&out), 0, "{said}: {}", stderr(&out));
        let id = said.strip_prefix("mail:").unwrap();
        assert_eq!(
            envelope(&out.stdout)["data"],
            json!({ "id": id, "url": "https://www.icloud.com/mail/", "opened": true })
        );
        h.json(&["open", id]);
    }
    assert_eq!(h.opened().len(), 2 * said_ids.len());
    std::fs::remove_file(h.path("opened.log")).unwrap();
    for id in &said_ids {
        h.json(&["open", id.strip_prefix("mail:").unwrap()]);
    }
    assert_eq!(h.opened(), vec!["https://www.icloud.com/mail/"; said_ids.len()]);
    assert_eq!(stdout(&h.run(&["open", &lunch, "--ids-only"])), format!("{lunch}\n"));

    // What is not written as a thread's or a draft's ID opens nothing.
    let opened = h.opened().len();
    for other in [
        "inbox",
        "draft:",
        "https://example.com/",
        "-t",
        "t a",
        &format!("{lunch}/m1"),
    ] {
        let e = h.fails(&["open", "--", other], "usage");
        assert!(e["hint"].as_str().unwrap().contains("draft list"), "{e}");
    }
    assert_eq!(h.opened().len(), opened);
    // With no ID, iCloud Mail on the web.
    assert_eq!(
        h.json(&["open"])["data"],
        json!({ "id": null, "url": "https://www.icloud.com/mail/", "opened": true })
    );
    assert_eq!(h.opened().len(), opened + 1);
    assert_eq!(
        h.mail.state.lock().unwrap().log.len(),
        asked,
        "`open` asks iCloud nothing"
    );

    // An opener that fails is a failure.
    write_script(&h.path("bin/xdg-open"), "#!/bin/sh\nexit 3\n");
    h.fails(&["open", &lunch], "error");
}

/// With the Mail window installed (the icloud-mail package; here the binary `$ICLOUD_MAIL_APP` names), `open`
/// becomes the window, in the same process: with no arguments for the Inbox, with `open` and the ID for a thread or
/// a draft, its ID checked first. The browser is not asked, nor iCloud.
#[test]
fn open_runs_the_window_where_it_is_installed() {
    let h = home();
    let app = h.path("icloud-mail-app");
    let marker = h.path("ran");
    write_script(
        &app,
        &format!("#!/bin/sh\necho \"$#\" \"$@\" > '{}'\nexit 7\n", marker.display()),
    );
    let run = |args: &[&str]| h.command(args).env("ICLOUD_MAIL_APP", &app).output().unwrap();
    let out = run(&["open"]);
    assert_eq!(code(&out), 7, "{}", stderr(&out));
    assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), "0");
    let lunch = "teyJmIjoiSU5CT1giLCJ0IjoidC1sdW5jaCJ9";
    for id in [lunch, "draft:77"] {
        let out = run(&["open", id]);
        assert_eq!(code(&out), 7, "{}", stderr(&out));
        assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), format!("2 open {id}"));
    }
    // Through `icloud open mail:<id>`, as Ghost's cards run it.
    let out = h
        .command_of(&["open", &format!("mail:{lunch}")])
        .env("ICLOUD_MAIL_APP", &app)
        .output()
        .unwrap();
    assert_eq!(code(&out), 7, "{}", stderr(&out));
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap().trim(),
        format!("2 open {lunch}")
    );
    // What is not an ID starts nothing.
    std::fs::remove_file(&marker).unwrap();
    let e = failure(&run(&["--json", "open", "--", "inbox"]));
    assert_eq!(e["error"]["code"], "usage");
    assert!(!marker.exists());
    assert!(h.opened().is_empty(), "the browser was asked: {:?}", h.opened());
    assert!(
        h.mail.state.lock().unwrap().log.is_empty(),
        "`open` asks iCloud nothing"
    );
}

#[test]
fn watch_prints_a_line_for_each_thread_with_new_mail() {
    let h = home();
    // From a time: what came since, oldest first, a JSON object a line.
    let since = (T0 + HOUR).to_string();
    let o = h.run(&["watch", "--since", &since, "--max-polls", "1", "--interval", "1"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let lines: Vec<Value> = stdout(&o).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 3, "{lines:?}");
    let lunch = id_of(&h.json(&["list"]), "Lunch?");
    assert_eq!(
        lines[0],
        json!({ "source": "mail", "id": lunch, "at": T0 + 2 * HOUR, "from": "Bob Lee", "subject": "Lunch?",
            "text": "Text of Re: Lunch?", "unread": true })
    );
    assert_eq!(
        lines.iter().map(|l| l["subject"].as_str().unwrap()).collect::<Vec<_>>(),
        ["Lunch?", "Weekly news", "Win big"]
    );
    let asked = h.mail.log("/thread/search");
    assert_eq!(asked[0].body["since"], T0 + HOUR);
    assert_eq!(asked[0].body["sessionHeaders"]["folder"], "INBOX");

    // Without one: only what comes after the newest mail there is, so nothing at first.
    let o = h.run(&["watch", "--max-polls", "1"]);
    assert_eq!((code(&o), stdout(&o).as_str()), (0, ""), "{}", stderr(&o));

    // It only reads.
    let st = h.mail.state.lock().unwrap();
    // The Inbox's listing, and the account's own addresses, which a listing tells your mail from others' by.
    let asked: Vec<&str> = st.log.iter().map(|r| r.path.as_str()).collect();
    assert!(
        st.log
            .iter()
            .all(|r| r.path.ends_with("/thread/search")
                || (r.method == "GET" && r.path.ends_with("/preference/web/all"))),
        "{asked:?}"
    );
    assert!(!st.messages.iter().find(|m| m.uid == "12").unwrap().seen);
    drop(st);
    assert!(!h.path("home").exists() && !h.path("xdg").exists(), "nothing is saved");

    // A look that fails is said and tried again; a wrong interval is refused.
    h.mail.state.lock().unwrap().garbage = true;
    let o = h.run(&["watch", "--since", "0", "--max-polls", "1", "--interval", "1"]);
    assert_eq!((code(&o), stdout(&o).as_str()), (0, ""));
    assert!(stderr(&o).contains("retrying"), "{}", stderr(&o));
    h.mail.state.lock().unwrap().garbage = false;
    for interval in ["0", "3601"] {
        let e = h.fails(&["watch", "--interval", interval, "--max-polls", "1"], "usage");
        assert!(e["message"].as_str().unwrap().contains("1 to 3600"), "{e}");
    }
    h.fails(&["watch", "--interval", "soon"], "usage");
}

/// A watch whose run ends by itself, or is ended after `secs` seconds: its output.
fn finished(mut child: std::process::Child, secs: u64) -> Output {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() > until {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

/// With iCloud's push, a watch looks when Mail changes, not on its interval (an hour here); it renews its
/// registration; and a registry that refuses it leaves the watch looking every --interval, said once.
#[test]
fn watch_looks_when_icloud_pushes_and_polls_without_push() {
    use icloud_app::fake_push::FakePush;
    let h = home();
    let push = FakePush::start();
    let searches = || h.mail.log("/thread/search").len();
    let spawn = |args: &[&str], renew: Option<&str>| {
        let mut c = h.command(args);
        c.env("ICLOUD_PUSH_MOCK_URL", &push.url)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if let Some(ms) = renew {
            c.env("ICLOUD_PUSH_RENEW_MS", ms);
        }
        c.spawn().unwrap()
    };
    // Looks: the first, one as push comes up (what came meanwhile), one for the push.
    let child = spawn(&["watch", "--interval", "3600", "--max-polls", "3"], None);
    assert!(push.wait_for(20, |s| s.registrations.len() == 1), "registered");
    assert_eq!(push.state.lock().unwrap().registrations[0], ["com.me.mail"]);
    let start = std::time::Instant::now();
    while searches() < 2 && start.elapsed().as_secs() < 20 {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    h.mail.state.lock().unwrap().messages.push(FMessage::new(
        "60",
        "INBOX",
        "t-new",
        "Cy <cy@example.com>",
        "Pushed",
        T0 + 5 * HOUR,
    ));
    assert_eq!(push.push("com.me.mail"), 1);
    let o = finished(child, 30);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let lines: Vec<Value> = stdout(&o).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["subject"], "Pushed");
    assert!(push.wait_for(5, |s| !s.acks.is_empty()), "the push was acknowledged");
    assert!(stderr(&o).is_empty(), "push was up: nothing to say: {}", stderr(&o));

    // A registration renewed (here after a fifth of a second): a new connection, a new registration, a look.
    let before = push.state.lock().unwrap().connections;
    let child = spawn(&["watch", "--interval", "3600", "--max-polls", "4"], Some("200"));
    let o = finished(child, 30);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(push.state.lock().unwrap().connections >= before + 3, "renewed");

    // The registry refuses (HTTP 400): said once, and the watch looks every --interval.
    push.state.lock().unwrap().refuse = Some(400);
    let asked = searches();
    let child = spawn(&["watch", "--interval", "1", "--max-polls", "3"], None);
    let o = finished(child, 30);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let err = stderr(&o);
    assert_eq!(err.matches("push is not available").count(), 1, "{err}");
    assert!(err.contains("HTTP 400") && err.contains("every 1s"), "{err}");
    // Where to start from, then three looks.
    assert_eq!(searches(), asked + 4);
}

#[test]
fn watch_emits_deleted_when_a_thread_leaves_inbox_on_push() {
    use icloud_app::fake_push::FakePush;
    let h = home();
    let push = FakePush::start();
    let lunch = id_of(&h.json(&["list"]), "Lunch?");
    let searches = || h.mail.log("/thread/search").len();
    let mut c = h.command(&["watch", "--interval", "3600", "--max-polls", "3"]);
    c.env("ICLOUD_PUSH_MOCK_URL", &push.url)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = c.spawn().unwrap();
    assert!(push.wait_for(20, |s| s.registrations.len() == 1), "registered");
    let start = std::time::Instant::now();
    while searches() < 2 && start.elapsed().as_secs() < 20 {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // Remove the "Lunch?" thread from INBOX (deleted or archived) and push.
    h.mail
        .state
        .lock()
        .unwrap()
        .messages
        .retain(|m| m.subject != "Lunch?" && m.subject != "Re: Lunch?");
    assert_eq!(push.push("com.me.mail"), 1);
    let o = finished(child, 30);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let lines: Vec<Value> = stdout(&o).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert!(
        lines
            .iter()
            .any(|l| l["source"] == "mail" && l["change"] == "deleted" && l["id"] == lunch),
        "{lines:?}"
    );

    // With --thread (without --exit-on-first), deletions of unrelated threads are suppressed
    // while deletion of the watched thread is emitted.
    let h2 = home();
    let push2 = FakePush::start();
    let lunch2 = id_of(&h2.json(&["list"]), "Lunch?");
    let searches2 = || h2.mail.log("/thread/search").len();
    let mut c2 = h2.command(&["watch", "--thread", &lunch2, "--interval", "3600", "--max-polls", "3"]);
    c2.env("ICLOUD_PUSH_MOCK_URL", &push2.url)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child2 = c2.spawn().unwrap();
    assert!(push2.wait_for(20, |s| s.registrations.len() == 1), "registered");
    let start2 = std::time::Instant::now();
    while searches2() < 4 && start2.elapsed().as_secs() < 20 {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    h2.mail
        .state
        .lock()
        .unwrap()
        .messages
        .retain(|m| m.thread != "t-lunch" && m.thread != "t-news");
    assert_eq!(push2.push("com.me.mail"), 1);
    let o2 = finished(child2, 30);
    assert_eq!(code(&o2), 0, "{}", stderr(&o2));
    let lines2: Vec<Value> = stdout(&o2).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines2.len(), 1, "only the watched thread's deletion: {lines2:?}");
    assert_eq!(lines2[0]["change"], "deleted");
    assert_eq!(lines2[0]["id"], lunch2);
}

#[test]
fn watch_filters_by_thread_and_exits_on_first_incoming() {
    let h = home();
    let inbox = h.json(&["list"]);
    let lunch = id_of(&inbox, "Lunch?");
    let news = id_of(&inbox, "Weekly news");
    let lunch_sent = id_of(&h.json(&["list", "--mailbox", "sent"]), "Lunch?");
    let lunch_archive = thread_id("Archive", "t-lunch");
    let since = (T0 + HOUR).to_string();

    // --thread filters to the requested conversation, accepting Inbox, Sent, and Archive IDs.
    for target in [&lunch, &lunch_sent, &lunch_archive] {
        let o = h.run(&["watch", "--since", &since, "--thread", target, "--max-polls", "1"]);
        assert_eq!(code(&o), 0, "{target}: {}", stderr(&o));
        let lines: Vec<Value> = stdout(&o).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 1, "{target}: {lines:?}");
        assert_eq!(lines[0]["id"], lunch);
        assert_eq!(lines[0]["subject"], "Lunch?");
    }

    // --exit-on-first without --thread emits only the oldest matching incoming thread and exits 0 without --max-polls.
    let o = h.run(&["watch", "--since", &since, "--exit-on-first"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let lines: Vec<Value> = stdout(&o).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["id"], lunch);

    // --thread + --exit-on-first skips earlier unrelated threads and exits 0 on the matching one.
    let o = h.run(&["watch", "--since", &since, "--thread", &news, "--exit-on-first"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let lines: Vec<Value> = stdout(&o).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["id"], news);
    assert_eq!(lines[0]["subject"], "Weekly news");

    // Validation errors fail immediately as usage without calling iCloud.
    let asks = h.mail.log("/thread/search").len();
    h.fails(&["watch", "--thread", ""], "usage");
    h.fails(&["watch", "--thread", "   "], "usage");
    for bad_timeout in ["0s", "0ms", "-5s", "30", "forever"] {
        h.fails(&["watch", "--timeout", bad_timeout], "usage");
    }
    assert_eq!(h.mail.log("/thread/search").len(), asks);
}

#[test]
fn watch_exit_on_first_ignores_deletions_until_matching_reply_arrives() {
    use icloud_app::fake_push::FakePush;
    let h = home();
    let push = FakePush::start();
    let lunch = id_of(&h.json(&["list"]), "Lunch?");
    let searches = || h.mail.log("/thread/search").len();

    let mut c = h.command(&[
        "watch",
        "--thread",
        &lunch,
        "--exit-on-first",
        "--interval",
        "3600",
        "--timeout",
        "30s",
    ]);
    c.env("ICLOUD_PUSH_MOCK_URL", &push.url)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    assert!(push.wait_for(20, |s| s.registrations.len() == 1), "registered");
    let start = std::time::Instant::now();
    // 1 (`list`) + 1 (seed) + 1 (poll 0) + 1 (post-Event::Up poll 1) = 4 searches.
    while searches() < 4 && start.elapsed().as_secs() < 20 {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    // 1. Delete/archive the watched thread and an unrelated thread -> must NOT emit deleted or exit.
    let before = searches();
    h.mail
        .state
        .lock()
        .unwrap()
        .messages
        .retain(|m| m.thread != "t-lunch" && m.thread != "t-news");
    assert_eq!(push.push("com.me.mail"), 1);
    while searches() <= before && start.elapsed().as_secs() < 20 {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        child.try_wait().unwrap().is_none(),
        "deletion must not trigger --exit-on-first"
    );

    // 2. An unrelated incoming thread arrives -> must NOT emit or exit.
    let before = searches();
    h.mail.state.lock().unwrap().messages.push(FMessage::new(
        "61",
        "INBOX",
        "t-other",
        "Other <other@example.com>",
        "Unrelated",
        T0 + 5 * HOUR,
    ));
    assert_eq!(push.push("com.me.mail"), 1);
    while searches() <= before && start.elapsed().as_secs() < 20 {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        child.try_wait().unwrap().is_none(),
        "unrelated thread must not trigger --thread --exit-on-first"
    );

    // 3. Matching reply arrives in Inbox -> emits only that incoming event and exits 0 immediately.
    h.mail.state.lock().unwrap().messages.push(FMessage::new(
        "62",
        "INBOX",
        "t-lunch",
        "Bob Lee <bob@example.com>",
        "Re: Lunch?",
        T0 + 6 * HOUR,
    ));
    assert_eq!(push.push("com.me.mail"), 1);
    let o = finished(child, 20);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let lines: Vec<Value> = stdout(&o).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].get("change").is_none(), "no deleted event: {lines:?}");
    assert_eq!(lines[0]["id"], lunch);
    assert_eq!(lines[0]["at"], T0 + 6 * HOUR);
}

#[test]
fn watch_timeout_exits_cleanly_with_and_without_push() {
    use icloud_app::fake_push::FakePush;
    let h = home();

    // Without push: exits 0 cleanly after --timeout even when --interval is 3600s.
    let started = std::time::Instant::now();
    let o = h.run(&["watch", "--interval", "3600", "--timeout", "150ms"]);
    let elapsed = started.elapsed();
    assert_eq!((code(&o), stdout(&o).as_str()), (0, ""), "{}", stderr(&o));
    assert!(
        elapsed >= std::time::Duration::from_millis(120) && elapsed < std::time::Duration::from_secs(5),
        "unexpected timeout duration: {elapsed:?}"
    );

    // With push connected and quiet: exits 0 cleanly after --timeout with no hanging process.
    let push = FakePush::start();
    let started = std::time::Instant::now();
    let mut c = h.command(&["watch", "--interval", "3600", "--timeout", "300ms"]);
    c.env("ICLOUD_PUSH_MOCK_URL", &push.url)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let o = finished(c.spawn().unwrap(), 10);
    let elapsed = started.elapsed();
    assert_eq!((code(&o), stdout(&o).as_str()), (0, ""), "{}", stderr(&o));
    assert!(
        elapsed >= std::time::Duration::from_millis(250) && elapsed < std::time::Duration::from_secs(5),
        "unexpected push timeout duration: {elapsed:?}"
    );
}

#[test]
fn the_addresses_are_those_mail_sends_from() {
    let h = home();
    let v = h.json(&["address", "list"]);
    assert_eq!(
        v["data"],
        json!([
            { "name": "Mock User", "email": "ann@icloud.com" },
            { "name": "Ann at Home", "email": "hi@ann.example" }
        ])
    );
    assert_eq!(v["summary"], "2 addresses");
    assert_eq!(
        stdout(&h.run(&["address", "list", "--ids-only"])),
        "ann@icloud.com\nhi@ann.example\n"
    );
    assert_eq!(stdout(&h.run(&["address", "list", "--count"])), "2\n");
    assert_eq!(
        stdout(&h.run(&["address", "list", "--styled"])),
        "Mock User <ann@icloud.com>\nAnn at Home <hi@ann.example>\n"
    );
    let asked = h.mail.log("/preference/web/all").pop().unwrap();
    assert_eq!(asked.path, "/cc/mail/v1/account/mock/preference/web/all");
    assert_eq!(asked.query["userEntryPoint"], "/mail/load");
}

#[test]
fn every_command_has_help_that_states_the_contract() {
    let h = home();
    let top = stdout(&h.run(&["--help"]));
    assert!(top.contains("Usage: icloud mail"), "{top}");
    for flag in ["--json", "--quiet", "--ids-only", "--count"] {
        assert!(top.contains(flag), "top --help lacks {flag}");
    }
    let listed: Vec<&str> = top
        .lines()
        .skip_while(|l| !l.starts_with("Commands:"))
        .skip(1)
        .take_while(|l| !l.trim().is_empty())
        .filter_map(|l| l.split_whitespace().next())
        .filter(|name| *name != "help")
        .collect();
    assert!(listed.len() >= 12, "{listed:?}");
    for expected in [
        "list",
        "search",
        "show",
        "edit",
        "delete",
        "send",
        "reply",
        "forward",
        "export",
        "sync",
        "watch",
        "open",
        "draft",
        "attachment",
        "address",
    ] {
        assert!(listed.contains(&expected), "{expected} missing from --help: {listed:?}");
    }
    // Every command that runs says its output and its error codes, from its record.
    let text = stdout(&h.run(&["show", "--help"]));
    for stated in ["JSON (data):", "sign_in_required", "not_found", "usage", "bad_response"] {
        assert!(text.contains(stated), "{stated}: {text}");
    }
    let version = h.command_of(&["--version"]).output().unwrap();
    assert!(stdout(&version).starts_with("icloud "), "{}", stdout(&version));
    // No command, or one there is not, is a usage error and asks iCloud nothing.
    h.fails(&["frobnicate"], "usage");
    assert!(h.mail.state.lock().unwrap().log.is_empty());
}

#[test]
fn sync_mirrors_threads_to_markdown_and_prunes_stale_files() {
    use std::os::unix::fs::PermissionsExt;
    let h = home();
    // Add an HTML-only message with unsafe script tags to verify clean plain-text rendering.
    let mut html_only = FMessage::new(
        "40",
        "INBOX",
        "t-html",
        "Alerts <alerts@example.org>",
        "Security Alert",
        T0 + 5 * HOUR,
    );
    html_only.text = String::new();
    html_only.html = Some("<script>alert('xss')</script><style>p{color:red}</style><p>Safe <b>body</b>.</p>".into());
    h.mail.state.lock().unwrap().messages.push(html_only);

    // --dry-run touches neither iCloud nor disk.
    let dry = h.json(&["sync", "--dry-run"]);
    assert_eq!(dry["data"]["dry_run"], true);
    assert!(!h.path("home/Mail/iCloud").exists());
    assert!(h.mail.state.lock().unwrap().log.is_empty());

    // Default sync writes ~/Mail/iCloud/{inbox,archive,sent,Drafts} + _status.json and emits no GHOST_SOURCES.
    let out = h.run_said(&["sync"]);
    let v = envelope(&out.stdout);
    assert!(h.said().is_empty(), "sync must not write GHOST_SOURCES");
    let mirror = h.path("home/Mail/iCloud");
    assert_eq!(v["data"]["dir"], mirror.to_str().unwrap());
    assert_eq!(v["data"]["mailboxes"], json!(["inbox", "archive", "sent"]));
    assert_eq!(v["data"]["threads"], 6); // 4 inbox + 1 archive + 1 sent
    assert_eq!(v["data"]["written"], 6);
    assert_eq!(v["data"]["removed"], 0);
    assert!(!h.mail.seen("12"), "sync must not mark messages read");

    // Directory permissions 0700, file permissions 0600, Drafts/ exists.
    assert_eq!(std::fs::metadata(&mirror).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(
        std::fs::metadata(mirror.join("Drafts")).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(mirror.join("inbox")).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let status_path = mirror.join("_status.json");
    assert_eq!(
        std::fs::metadata(&status_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let status: Value = serde_json::from_str(&std::fs::read_to_string(&status_path).unwrap()).unwrap();
    assert_eq!(status["threads"], 6);

    // Inspect mirrored Lunch? and Security Alert thread files.
    let inbox_files: Vec<PathBuf> = std::fs::read_dir(mirror.join("inbox"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(inbox_files.len(), 4);
    for p in &inbox_files {
        assert_eq!(std::fs::metadata(p).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let lunch_file = inbox_files
        .iter()
        .find(|p| p.file_name().unwrap().to_str().unwrap().contains("-lunch-"))
        .unwrap();
    let lunch_md = std::fs::read_to_string(lunch_file).unwrap();
    for expected in [
        "mailbox: inbox\n",
        "subject: \"Lunch?\"\n",
        "from: \"Bob Lee <bob@example.com>\"\n",
        "unread: true\n",
        "has_attachments: true\n",
        "Text of Lunch?",
        "Attachments: menu.pdf (application/pdf, 13 B)",
    ] {
        assert!(lunch_md.contains(expected), "{expected} missing in:\n{lunch_md}");
    }

    let alert_file = inbox_files
        .iter()
        .find(|p| p.file_name().unwrap().to_str().unwrap().contains("-security-alert-"))
        .unwrap();
    let alert_md = std::fs::read_to_string(alert_file).unwrap();
    assert!(alert_md.contains("Safe body."), "{alert_md}");
    assert!(
        !alert_md.contains("<script>") && !alert_md.contains("alert('xss')") && !alert_md.contains("<b>"),
        "raw unsafe HTML leaked:\n{alert_md}"
    );

    // Re-sync with no changes rewrites 0 files.
    let v = h.json(&["sync"]);
    assert_eq!(
        (v["data"]["written"].as_u64(), v["data"]["removed"].as_u64()),
        (Some(0), Some(0))
    );

    // Stale thread files in synced folders are pruned; Drafts/ is never touched.
    let user_draft = mirror.join("Drafts/my-draft.md");
    std::fs::write(&user_draft, "---\nto: bob@example.com\nsubject: Hi\n---\n\nHello\n").unwrap();
    let stale = mirror.join("inbox/2020-01-01-old-stale-0000000000.md");
    std::fs::write(&stale, "stale").unwrap();
    h.mail.state.lock().unwrap().messages.retain(|m| m.thread != "t-offer");
    let v = h.json(&["sync", "--mailbox", "inbox"]);
    assert_eq!(v["data"]["threads"], 3);
    assert_eq!(v["data"]["removed"], 2); // stale file + removed t-offer
    assert!(!stale.exists());
    assert!(user_draft.exists(), "Drafts/ must never be pruned");
    assert_eq!(std::fs::read_dir(mirror.join("archive")).unwrap().count(), 1);

    // Custom --dir + --limit respects limit.
    let custom = h.path("custom-mail");
    let v = h.json(&[
        "sync",
        "--dir",
        custom.to_str().unwrap(),
        "--mailbox",
        "inbox",
        "--limit",
        "2",
    ]);
    assert_eq!(v["data"]["threads"], 2);
    assert_eq!(std::fs::read_dir(custom.join("inbox")).unwrap().count(), 2);
    assert!(custom.join("Drafts").is_dir());
    assert!(!custom.join("archive").exists());

    // Invalid args fail cleanly.
    h.fails(&["sync", "--limit", "0"], "usage");
    h.fails(&["sync", "--interval", "0"], "usage");
}

#[test]
fn sync_follow_updates_mirrored_threads_on_push() {
    use icloud_app::fake_push::FakePush;
    let h = home();
    let push = FakePush::start();
    let dir = h.path("follow-mail");
    let searches = || h.mail.log("/thread/search").len();

    let mut c = h.command(&[
        "sync",
        "--dir",
        dir.to_str().unwrap(),
        "--mailbox",
        "inbox",
        "--follow",
        "--interval",
        "3600",
        "--max-polls",
        "2",
    ]);
    c.env("ICLOUD_PUSH_MOCK_URL", &push.url)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = c.spawn().unwrap();
    assert!(push.wait_for(20, |s| s.registrations.len() == 1), "registered");
    // Wait for initial sync (search 1) + post-registration catch-up poll (search 2).
    let start = std::time::Instant::now();
    while searches() < 2 && start.elapsed().as_secs() < 20 {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(std::fs::read_dir(dir.join("inbox")).unwrap().count(), 3);

    // Add a new thread and remove an existing one, then push.
    {
        let mut st = h.mail.state.lock().unwrap();
        st.messages.retain(|m| m.thread != "t-offer");
        st.messages.push(FMessage::new(
            "60",
            "INBOX",
            "t-pushed",
            "Cy <cy@example.com>",
            "Pushed Update",
            T0 + 5 * HOUR,
        ));
    }
    assert_eq!(push.push("com.me.mail"), 1);
    let o = finished(child, 30);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let v = envelope(&o.stdout);
    assert_eq!(v["data"]["threads"], 3);
    let names: Vec<String> = std::fs::read_dir(dir.join("inbox"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(names.iter().any(|n| n.contains("-pushed-update-")), "{names:?}");
    assert!(!names.iter().any(|n| n.contains("-win-big-")), "{names:?}");
}

#[test]
fn send_draft_file_respects_safety_and_deletes_on_confirmed_send() {
    let h = home();
    let lunch = id_of(&h.json(&["list"]), "Lunch?");
    std::fs::write(h.path("plan.txt"), "the plan").unwrap();

    // 1. Compose draft file with to, cc, bcc, from, subject, attach.
    let draft = h.path("compose.md");
    std::fs::write(
        &draft,
        "\
---
to: Carol <carol@example.com>
cc:
  - dave@example.com
bcc: [eve@example.com]
from: hi@ann.example
subject: \"Ferry plan\"
attach:
  - plan.txt
---

Two for the 9:10 ferry.
",
    )
    .unwrap();

    // Missing --yes is refused and leaves draft file intact.
    let e = h.fails(&["send", "--draft-file", draft.to_str().unwrap()], "usage");
    assert!(e["message"].as_str().unwrap().contains("asks before it sends"), "{e}");
    assert!(draft.exists());
    assert!(h.mail.state.lock().unwrap().sent.is_empty());

    // --dry-run previews the exact request without sending or deleting the file.
    let v = h.json(&["send", "--draft-file", draft.to_str().unwrap(), "--dry-run"]);
    assert_eq!(v["data"]["dry_run"], true);
    let req = &v["data"]["request"];
    assert_eq!(req["from"], "hi@ann.example");
    assert_eq!(req["to"], json!(["Carol <carol@example.com>"]));
    assert_eq!(req["cc"], json!(["dave@example.com"]));
    assert_eq!(req["bcc"], json!(["eve@example.com"]));
    assert_eq!(req["subject"], "Ferry plan");
    assert_eq!(req["text"], "Two for the 9:10 ferry.");
    assert_eq!(
        req["attachments"],
        json!([{ "filename": "plan.txt", "mime_type": "text/plain", "size": 8 }])
    );
    assert!(draft.exists());
    assert!(h.mail.state.lock().unwrap().sent.is_empty());

    // Error on server leaves draft file untouched.
    h.mail.state.lock().unwrap().status = Some(503);
    h.fails(&["send", "--draft-file", draft.to_str().unwrap(), "--yes"], "http");
    assert!(draft.exists());
    h.mail.state.lock().unwrap().status = None;

    // --keep --yes sends once and keeps the draft file.
    let v = h.json(&["send", "--draft-file", draft.to_str().unwrap(), "--keep", "--yes"]);
    assert_eq!(v["data"], json!({ "thread_id": null }));
    assert_eq!(h.mail.state.lock().unwrap().sent.len(), 1);
    assert!(draft.exists(), "--keep must preserve the draft file");

    // Confirmed --yes without --keep sends once and deletes the draft file.
    let v = h.json(&["send", "--draft-file", draft.to_str().unwrap(), "--yes"]);
    assert_eq!(v["data"], json!({ "thread_id": null }));
    assert_eq!(h.mail.state.lock().unwrap().sent.len(), 2);
    assert!(!draft.exists(), "confirmed send must delete the draft file");

    // 2. Reply draft file with reply_to + reply_all sends a threaded reply and deletes the file.
    let reply_draft = h.path("reply.md");
    std::fs::write(
        &reply_draft,
        format!("---\nreply_to: {lunch}\nreply_all: true\n---\n\nFriday works for me!\n"),
    )
    .unwrap();
    let v = h.json(&["send", "--draft-file", reply_draft.to_str().unwrap(), "--yes"]);
    assert_eq!(v["data"]["thread_id"], lunch);
    assert!(!reply_draft.exists());
    {
        let st = h.mail.state.lock().unwrap();
        assert_eq!(st.sent.len(), 3);
        let sent = &st.sent[2];
        assert_eq!(sent["to"], json!(["Bob Lee <bob@example.com>"]));
        assert_eq!(sent["subject"], "Re: Lunch?");
        assert_eq!(sent["headerInReplyTo"], "<12.t-lunch@example.com>");
        assert!(
            sent["textBody"]
                .as_str()
                .unwrap()
                .starts_with("Friday works for me!\n\nOn ")
        );
    }

    // 3. Invalid draft files and missing paths fail cleanly without touching the file.
    let bad = h.path("bad.md");
    std::fs::write(&bad, "---\nreply_to: teyJmIjoiSU5CT1giLCJ0IjoidC1nb25lIn0\n---\n\nHi\n").unwrap();
    h.fails(&["send", "--draft-file", bad.to_str().unwrap(), "--yes"], "not_found");
    assert!(bad.exists());
    h.fails(&["send", "--draft-file", "does-not-exist.md", "--yes"], "io");
    h.fails(
        &[
            "send",
            "--draft-file",
            bad.to_str().unwrap(),
            "--to",
            "x@example.com",
            "--yes",
        ],
        "usage",
    );
}

#[test]
fn e2b_empathy_empty_search_body_alias_yes_hint_and_non_tty_errors() {
    let h = home();

    // Empty search returns [] in JSON, explicit No matches (0) in summary & styled text, zero ANSI.
    let empty_json = h.json(&["search", "zzzz-never-matches"]);
    assert_eq!(empty_json["data"], json!([]));
    assert!(
        empty_json["summary"].as_str().unwrap().starts_with("No matches (0)"),
        "{empty_json}"
    );
    let styled_out = h.run(&["search", "zzzz-never-matches", "--styled"]);
    assert_eq!(code(&styled_out), 0);
    let styled_text = stdout(&styled_out);
    assert!(styled_text.starts_with("No matches (0)"), "{styled_text:?}");
    assert!(
        !styled_text.contains('\x1b'),
        "no ANSI escapes off TTY: {styled_text:?}"
    );

    // Cross-OS --body alias works on mail draft add.
    let draft = h.json(&[
        "draft",
        "add",
        "--to",
        "bob@example.com",
        "--subject",
        "Parity",
        "--body",
        "Hello via --body",
    ]);
    assert!(draft["data"]["id"].as_str().unwrap().starts_with("draft:"), "{draft}");

    // Missing --yes states clearly that nothing was deleted and suggests --dry-run / --yes.
    let id = h.json(&["list"])["data"][0]["id"].as_str().unwrap().to_string();
    let e = h.fails(&["delete", &id], "usage");
    assert!(e["message"].as_str().unwrap().contains("nothing was deleted"), "{e}");
    assert!(
        e["hint"].as_str().unwrap().contains("Nothing was deleted")
            && e["hint"].as_str().unwrap().contains("--dry-run")
            && e["hint"].as_str().unwrap().contains("--yes"),
        "{e}"
    );

    // Non-TTY styled error on wrong verb emits Try: hint with zero ANSI escapes.
    let bad = h.run(&["read", &id, "--styled"]);
    assert_eq!(code(&bad), 1);
    assert!(stdout(&bad).is_empty());
    let err = stderr(&bad);
    assert!(err.contains("hint: Try: icloud mail show <id>"), "{err:?}");
    assert!(!err.contains('\x1b'), "no ANSI escapes off TTY: {err:?}");
}
