//! The built `icloud contacts` against the fake iCloud Contacts server
//! (contacts/examples/fake_contacts.rs) through `icloud-session`'s mock mode: no
//! D-Bus, no Apple account, a temporary data directory. From Cloud Contacts
//! 0.5.5's `tests/cli.rs`.

#[path = "../../contacts/examples/fake_contacts.rs"]
mod fake;

use std::net::TcpListener;
use std::process::Output;
use std::sync::Arc;

use icloud_app::testing::{app_command, code, envelope, stderr, stdout, write_script};
use serde_json::{Value, json};

struct Env {
    base: String,
    state: Arc<fake::State>,
    dir: icloud_session::temp::TempDir,
}

/// A seeded fake server of its own per test, and an empty home.
fn start() -> Env {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let state = Arc::new(fake::State::seeded());
    let s = state.clone();
    std::thread::spawn(move || fake::serve_with(listener, s));
    Env {
        base,
        state,
        dir: icloud_session::temp::tempdir().unwrap(),
    }
}

impl Env {
    /// Stdin not a terminal, `--data-dir <tmp>/data`, a home and XDG
    /// directories in the temp dir, and no session bus.
    fn run(&self, args: &[&str]) -> Output {
        app_command(env!("CARGO_BIN_EXE_icloud"), "contacts", &self.base, self.dir.path())
            .args(args)
            .env("FAKE_CONTACTS_QUIET", "1")
            // An agent's harness running the tests asks for what its commands show: these are not its commands.
            .env_remove("GHOST_SOURCES")
            .output()
            .unwrap()
    }

    /// A run that is asked what it showed (`GHOST_SOURCES`): its standard output, and the file's lines after it.
    fn said(&self, args: &[&str]) -> (String, Vec<Value>) {
        let file = self.dir.path().join("sources.jsonl");
        let out = app_command(env!("CARGO_BIN_EXE_icloud"), "contacts", &self.base, self.dir.path())
            .args(args)
            .env("FAKE_CONTACTS_QUIET", "1")
            .env("GHOST_SOURCES", &file)
            .output()
            .unwrap();
        let lines = std::fs::read_to_string(&file).unwrap_or_default();
        (
            stdout(&out),
            lines.lines().map(|l| serde_json::from_str(l).unwrap()).collect(),
        )
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert_eq!(code(&out), 0, "{args:?}: {}", stderr(&out));
        stdout(&out)
    }

    /// The `data` of the JSON envelope on stdout (the default when piped).
    fn json(&self, args: &[&str]) -> Value {
        let v = envelope(self.ok(args));
        assert_eq!(v["ok"], true, "{v}");
        v["data"].clone()
    }

    /// Human-readable text: `--styled` forces it even when piped.
    fn styled(&self, args: &[&str]) -> String {
        let mut all = args.to_vec();
        all.push("--styled");
        self.ok(&all)
    }

    /// A failing run: its exit code and the error object of the envelope.
    fn fails(&self, args: &[&str]) -> (i32, Value) {
        let out = self.run(args);
        // A failure leaves stdout to successful output alone: the error object is on stderr.
        assert_eq!(stdout(&out), "", "{args:?}");
        let v = envelope(&out.stderr);
        assert_eq!(v["ok"], false, "{args:?}: {v}");
        (code(&out), v["error"].clone())
    }

    /// A failing run: its exit code and error code.
    fn error(&self, args: &[&str]) -> (i32, String) {
        let (exit, e) = self.fails(args);
        (exit, e["code"].as_str().unwrap().to_owned())
    }

    /// The card writes sent: `(method, body)`, method "" for a create.
    fn writes(&self) -> Vec<(String, Value)> {
        self.state
            .requests()
            .into_iter()
            .filter(|r| r["path"] == "/co/contacts/card/")
            .map(|r| {
                (
                    r["query"]["method"].as_str().unwrap_or("").to_owned(),
                    r["body"].clone(),
                )
            })
            .collect()
    }
}

fn names(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn lists_sorted_by_last_name_and_searches() {
    let env = start();
    assert_eq!(
        names(&env.json(&["list"])),
        ["Acme Hardware", "Bob Berg", "Ann Lee", "Mock User"]
    );
    assert_eq!(names(&env.json(&["search", "acme"])), ["Acme Hardware", "Ann Lee"]);
    // Digits match phone numbers whatever their punctuation.
    assert_eq!(names(&env.json(&["search", "010 0100"])), ["Ann Lee"]);
    let text = env.styled(&["list", "--cached"]);
    assert!(
        text.contains("Ann Lee  (Acme, +1 (555) 010-0100, ann@acme.example)"),
        "{text}"
    );
}

/// Where `GHOST_SOURCES` names a file, a command that shows contacts adds a line a contact to it (Ghost's
/// CONTRACTS.md, "Sources"), prints what it prints without it, and one that changes or only reports adds none.
#[test]
fn a_command_says_the_contacts_it_showed_where_it_is_asked() {
    let env = start();
    let plain = env.ok(&["search", "acme"]);
    assert!(!env.dir.path().join("sources.jsonl").exists());

    let (asked, said) = env.said(&["search", "acme", "--cached"]);
    assert_eq!(asked, plain);
    assert_eq!(
        said,
        [
            json!({ "app": "icloud", "id": "contacts:ACME-CO", "how": "listed", "title": "Acme Hardware", "text": "+1 555 010 0000" }),
            json!({ "app": "icloud", "id": "contacts:ANN-LEE", "how": "listed", "title": "Ann Lee", "from": "Acme", "text": "+1 (555) 010-0100, +1 555 010 0199, ann@acme.example" }),
        ]
    );
    // Added to, in every output mode; a command that shows no contact adds nothing.
    let (_, said) = env.said(&["show", "ann lee", "--cached", "--styled"]);
    assert_eq!(said.len(), 3);
    assert_eq!(
        (said[2]["how"].as_str(), said[2]["id"].as_str()),
        (Some("read"), Some("contacts:ANN-LEE"))
    );
    let (_, said) = env.said(&["export", "bob", "--cached"]);
    assert_eq!(
        (said.len(), said[3]["how"].as_str(), said[3]["title"].as_str()),
        (4, Some("read"), Some("Bob Berg"))
    );
    for quiet in [
        &["status"][..],
        &["export", "--cached"],
        &["sync"],
        &["show", "nobody at all", "--cached"],
        &["edit", "bob", "--nickname", "Bobby"],
    ] {
        assert_eq!(env.said(quiet).1.len(), 4, "{quiet:?}");
    }
}

/// `status` and `--cached search -- WORDS` read what this computer holds and send nothing; the words are one
/// argument whatever they look like, and each contact has its name, phones and emails.
#[test]
fn status_and_cached_reads_send_nothing() {
    let env = start();
    env.ok(&["list"]);
    let sent = env.state.request_count();
    let status = envelope(env.ok(&["status", "--json"]));
    assert_eq!(status["ok"], true, "{status}");
    assert_eq!(status["data"], json!({ "signed_in": true, "contacts": 4 }), "{status}");
    let found = envelope(env.ok(&["--cached", "search", "--json", "--", "ann lee"]));
    assert_eq!(found["ok"], true, "{found}");
    assert_eq!(names(&found["data"]), ["Ann Lee"]);
    assert_eq!(
        found["data"][0]["phones"],
        json!([
            { "label": "mobile", "value": "+1 (555) 010-0100" },
            { "label": "work", "value": "+1 555 010 0199" }
        ])
    );
    assert_eq!(
        found["data"][0]["emails"],
        json!([{ "label": "work", "value": "ann@acme.example" }])
    );
    // Words shaped like an option are words after `--`, and match nobody.
    for words in ["--help", "-x'; $(id)"] {
        let none = envelope(env.ok(&["--cached", "search", "--json", "--", words]));
        assert_eq!(none["data"], json!([]), "{words}");
    }
    assert!(
        env.state.requests_since(sent).is_empty(),
        "{:?}",
        env.state.requests_since(sent)
    );
}

#[test]
fn shows_a_contact_by_name_phone_email_or_me() {
    let env = start();
    let ann = env.json(&["show", "ann lee"]);
    assert_eq!(ann["id"], "ANN-LEE");
    assert_eq!(
        ann["phones"][0],
        json!({ "label": "mobile", "value": "+1 (555) 010-0100" })
    );
    assert_eq!(ann["addresses"][0]["city"], "Springfield");
    assert_eq!(ann["birthday"], "1990-05-01");
    assert_eq!(ann["has_photo"], true);
    assert_eq!(env.json(&["show", "5550100100", "--cached"])["id"], "ANN-LEE");
    assert_eq!(env.json(&["show", "ANN@acme.example", "--cached"])["id"], "ANN-LEE");
    let me = env.json(&["show", "me", "--cached"]);
    assert_eq!((me["id"].as_str(), me["me"].as_bool()), (Some("ME-CARD"), Some(true)));
    let text = env.styled(&["show", "bob", "--cached"]);
    assert!(
        text.contains("phone:     +47 555 01 234  (iPhone)") && text.contains("Met at the conference"),
        "{text}"
    );
}

#[test]
fn not_found_and_ambiguous() {
    let env = start();
    let (exit, e) = env.fails(&["show", "zed"]);
    assert_eq!((exit, e["code"].as_str()), (1, Some("not_found")));
    assert!(e["hint"].as_str().unwrap().contains("icloud contacts search"), "{e}");
    // "a" is in several names: the hint lists them with their IDs.
    let (exit, e) = env.fails(&["show", "a", "--cached"]);
    assert_eq!((exit, e["code"].as_str()), (1, Some("ambiguous")));
    let hint = e["hint"].as_str().unwrap();
    assert!(
        hint.contains("Ann Lee  (ANN-LEE)") && hint.contains("(ACME-CO)"),
        "{hint}"
    );
    // The same for a command that changes something, and nothing was sent.
    assert_eq!(env.error(&["edit", "zed", "--last", "Z", "--cached"]).0, 1);
    assert_eq!(env.error(&["delete", "a", "--yes", "--cached"]).0, 1);
    assert!(env.writes().is_empty());
}

/// A failure exits 1 and leaves stdout empty, whatever its kind: in text mode it is `error:`/`hint:` lines on
/// stderr, and in every machine mode the error object on stderr, its `code` the kind.
#[test]
fn errors_go_to_stderr_as_text_or_json_and_exit_1() {
    let env = start();
    let out = env.run(&["show", "zed", "--styled"]);
    assert_eq!((code(&out), stdout(&out).as_str()), (1, ""));
    let err = stderr(&out);
    assert!(err.starts_with("error: no contact matches \"zed\"\nhint: "), "{err}");
    for flag in ["--json", "--quiet", "--ids-only", "--count"] {
        let out = env.run(&["show", "zed", "--cached", flag]);
        let v = envelope(&out.stderr);
        assert_eq!((code(&out), v["ok"].as_bool()), (1, Some(false)), "{flag}");
        assert_eq!(v["error"]["code"], "not_found", "{flag}");
        assert_eq!(stdout(&out), "", "{flag}");
    }
    // --help is no failure, and needs no display.
    let out = env.run(&["--help"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stdout(&out).contains("icloud contacts"));
    // A usage error clap finds reads the same way, and its hint gives a Try: recovery command.
    let (exit, e) = env.fails(&["list", "--no-such-flag"]);
    assert_eq!((exit, e["code"].as_str()), (1, Some("usage")));
    assert_eq!(e["hint"], "Try: icloud contacts list --help");
}

#[test]
fn the_envelope_ids_and_counts() {
    let env = start();
    let v = envelope(env.ok(&["list"]));
    assert_eq!(
        (v["ok"].as_bool(), v["summary"].as_str()),
        (Some(true), Some("4 contacts"))
    );
    assert_eq!(v["data"].as_array().unwrap().len(), 4);
    // `--json` is the same when piped; `--quiet` is only the data.
    assert_eq!(envelope(env.ok(&["list", "--cached", "--json"])), v);
    assert_eq!(envelope(env.ok(&["list", "--cached", "--quiet"])), v["data"]);
    assert_eq!(
        env.ok(&["list", "--cached", "--ids-only"]),
        "ACME-CO\nBOB-BERG\nANN-LEE\nME-CARD\n"
    );
    assert_eq!(
        env.ok(&["search", "acme", "--cached", "--ids-only"]),
        "ACME-CO\nANN-LEE\n"
    );
    assert_eq!(env.ok(&["list", "--cached", "--count"]), "4\n");
    assert_eq!(env.ok(&["search", "acme", "--cached", "--count"]), "2\n");
    assert_eq!(env.ok(&["search", "nobody", "--cached", "--count"]), "0\n");
    assert_eq!(env.ok(&["search", "nobody", "--cached", "--ids-only"]), "");
    assert_eq!(env.styled(&["search", "nobody", "--cached"]), "No contacts.\n");
    // ids-only wins over count, quiet and json.
    assert_eq!(
        env.ok(&["show", "ann", "--cached", "--json", "--count", "--ids-only"]),
        "ANN-LEE\n"
    );
    assert_eq!(env.ok(&["show", "ann", "--cached", "--count"]), "1\n");
    assert_eq!(env.ok(&["export", "ann", "bob", "--cached", "--count"]), "2\n");
    assert_eq!(
        env.ok(&["export", "ann", "bob", "--cached", "--ids-only"]),
        "ANN-LEE\nBOB-BERG\n"
    );
    // The ids of what a command changed.
    assert_eq!(
        env.ok(&["edit", "bob", "--cached", "--nickname", "B", "--ids-only"]),
        "BOB-BERG\n"
    );
    assert_eq!(
        env.ok(&["delete", "bob", "--cached", "--yes", "--ids-only"]),
        "BOB-BERG\n"
    );
    let id = env.ok(&["add", "--first", "Dee", "--ids-only"]);
    assert_eq!(env.json(&["show", id.trim()])["name"], "Dee");
}

#[test]
fn add_finds_its_card_by_id_in_a_changeset_of_others() {
    let env = start();
    env.ok(&["sync"]);
    // Another device changes Bob after this computer's tokens were issued:
    // the add's answer then lists Bob first.
    env.state
        .put(json!({ "contactId": "BOB-BERG", "firstName": "Bob", "lastName": "Berg", "nickName": "B" }));
    let bob_before = env.state.card("BOB-BERG").unwrap();
    let added = env.json(&[
        "add",
        "--cached",
        "--first",
        "Cleo",
        "--last",
        "Park",
        "--phone",
        "work=+44 20 7946 0000",
        "--email",
        "cleo@example.org",
        "--birthday",
        "07-04",
    ]);
    let c = &added["contact"];
    assert_eq!(c["name"], "Cleo Park");
    assert_eq!(c["phones"][0], json!({ "label": "work", "value": "+44 20 7946 0000" }));
    assert_eq!(c["emails"][0]["label"], "home");
    assert_eq!(c["birthday"], "07-04");
    let id = c["id"].as_str().unwrap();
    let local = id.strip_prefix("").unwrap();
    assert_eq!(env.state.card(local).unwrap()["birthday"], "1604-07-04");
    // Only the create was written; Bob is as the other device left him.
    assert_eq!(env.writes().len(), 1);
    assert_eq!(env.state.card("BOB-BERG").unwrap(), bob_before);
    // The cache has the new card, and Bob was not overwritten with it.
    assert_eq!(env.json(&["show", "cleo", "--cached"])["id"], id);
    assert_eq!(env.json(&["show", "bob", "--cached"])["name"], "Bob Berg");
}

#[test]
fn add_needs_a_name_phone_or_email() {
    let env = start();
    assert_eq!(env.error(&["add", "--notes", "who?"]), (1, "usage".into()));
    assert_eq!(env.error(&["add", "--phone", "call me"]), (1, "usage".into()));
    assert!(env.writes().is_empty());
    let company = env.json(&["add", "--company", "Globex", "--is-company"]);
    assert_eq!(
        (
            company["contact"]["name"].as_str(),
            company["contact"]["is_company"].as_bool()
        ),
        (Some("Globex"), Some(true))
    );
}

#[test]
fn edit_changes_only_what_it_names() {
    let env = start();
    let out = env.json(&[
        "edit",
        "ann",
        "--job-title",
        "Manager",
        "--nickname",
        "",
        "--phone",
        "home=+1 555 010 0177",
        "--remove-phone",
        "555-010-0199",
        "--remove-email",
        "ANN@ACME.EXAMPLE",
    ]);
    let c = &out["contact"];
    assert_eq!(c["job_title"], "Manager");
    let phones: Vec<&str> = c["phones"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["value"].as_str().unwrap())
        .collect();
    assert_eq!(phones, ["+1 (555) 010-0100", "+1 555 010 0177"]);
    assert_eq!(c["emails"], json!([]));
    // What this tool does not show went back as it was.
    let card = env.state.card("ANN-LEE").unwrap();
    assert_eq!(card["photo"]["signature"], "sig");
    assert_eq!(card["profiles"][0]["user"], "ann");
    assert_eq!(card["streetAddresses"][0]["field"]["city"], "Springfield");
    assert!(card.get("emailAddresses").is_none());
    let (method, body) = &env.writes()[0];
    assert_eq!(method, "PUT");
    assert_eq!(body["contacts"][0]["contactId"], "ANN-LEE");

    let (exit, e) = env.fails(&["edit", "ann", "--remove-phone", "999 999", "--cached"]);
    assert_eq!((exit, e["code"].as_str()), (1, Some("error")));
    assert!(
        e["message"].as_str().unwrap().contains("has no phone number 999 999"),
        "{e}"
    );
    assert_eq!(env.error(&["edit", "ann", "--cached"]), (1, "usage".into()));
}

#[test]
fn addresses_are_set_kept_by_their_parts_and_removed() {
    let env = start();
    let out = env.json(&[
        "edit",
        "ann",
        "--address",
        "work=1 Main St;Springfield;IL;62701;USA",
        "--address",
        ";Lisbon;;;Portugal",
    ]);
    let a = &out["contact"]["addresses"];
    assert_eq!(a.as_array().unwrap().len(), 2, "{a}");
    assert_eq!(a[0]["street"], "1 Main St");
    assert_eq!(a[0]["postal_code"], "62701");
    assert_eq!(a[1]["city"], "Lisbon");
    assert_eq!(
        (a[0]["label"].as_str(), a[1]["label"].as_str()),
        (Some("work"), Some("home"))
    );
    let card = env.state.card("ANN-LEE").unwrap();
    assert_eq!(card["streetAddresses"][1]["label"], "HOME");
    assert_eq!(card["streetAddresses"][0]["field"]["state"], "IL");
    assert!(card["streetAddresses"][1]["field"].get("street").is_none(), "{card}");

    for bad in [";;;;", "a;b;c;d;e;f"] {
        assert_eq!(
            env.error(&["edit", "ann", "--cached", "--address", bad]),
            (1, "usage".into()),
            "{bad}"
        );
    }
    assert_eq!(
        env.error(&["edit", "ann", "--cached", "--no-address", "--address", "x;y"]),
        (1, "usage".into())
    );
    let out = env.json(&["edit", "ann", "--no-address"]);
    assert_eq!(out["contact"]["addresses"], json!([]));
    assert!(env.state.card("ANN-LEE").unwrap().get("streetAddresses").is_none());
}

#[test]
fn an_edit_over_a_change_from_another_device_keeps_both() {
    let env = start();
    env.ok(&["sync"]);
    let mut theirs = env.state.card("ANN-LEE").unwrap();
    theirs["jobTitle"] = json!("Director");
    env.state.put(theirs);
    // The cached etag is now stale: iCloud refuses with 412, and the edit is
    // made again over the fresh card.
    let out = env.json(&["edit", "ann", "--cached", "--last", "Lee-Smith"]);
    assert_eq!(out["contact"]["last"], "Lee-Smith");
    assert_eq!(out["contact"]["job_title"], "Director");
    let puts: Vec<_> = env.writes().into_iter().filter(|(m, _)| m == "PUT").collect();
    assert_eq!(puts.len(), 2);
}

/// A label is changed by removing the value and adding it again: the
/// removal is by digits, whatever the label, so it must not take the value
/// just added with it.
#[test]
fn removing_and_adding_a_number_in_one_edit_relabels_it() {
    let env = start();
    let out = env.json(&[
        "edit",
        "ann",
        "--phone",
        "home=+1 555 010 0199",
        "--remove-phone",
        "555-010-0199",
    ]);
    assert_eq!(
        out["contact"]["phones"],
        json!([
            { "label": "mobile", "value": "+1 (555) 010-0100" },
            { "label": "home", "value": "+1 555 010 0199" },
        ])
    );
}

/// The same edit over a card another device changed meanwhile: the number
/// written anew is not taken for one the fresh card "already has" (the one
/// the same edit removes).
#[test]
fn rewriting_a_number_over_a_change_from_another_device_keeps_it() {
    let env = start();
    env.ok(&["sync"]);
    let mut theirs = env.state.card("ANN-LEE").unwrap();
    theirs["jobTitle"] = json!("Director");
    env.state.put(theirs);
    let out = env.json(&[
        "edit",
        "ann",
        "--cached",
        "--remove-phone",
        "555-010-0199",
        "--phone",
        "work=+1-555-010-0199",
    ]);
    assert_eq!(out["contact"]["job_title"], "Director");
    assert_eq!(
        out["contact"]["phones"],
        json!([
            { "label": "mobile", "value": "+1 (555) 010-0100" },
            { "label": "work", "value": "+1-555-010-0199" },
        ])
    );
}

#[test]
fn expired_tokens_are_renewed_once() {
    let env = start();
    env.ok(&["sync"]);
    env.state.expire_tokens();
    let out = env.json(&["edit", "bob", "--cached", "--company", "Fjord AS"]);
    assert_eq!(out["contact"]["company"], "Fjord AS");
    let startups = env
        .state
        .requests()
        .iter()
        .filter(|r| r["path"] == "/co/startup")
        .count();
    assert_eq!(startups, 2, "the sync's, then one for fresh tokens");
}

#[test]
fn delete_asks_or_needs_yes() {
    let env = start();
    // Piped: nobody can be asked, in a machine mode or as text.
    let (exit, e) = env.fails(&["delete", "bob"]);
    assert_eq!((exit, e["code"].as_str()), (1, Some("usage")));
    assert_eq!(
        e["hint"],
        "Nothing was deleted. Try: `icloud contacts delete ... --dry-run` to preview, or confirm with the user and pass `--yes`"
    );
    let out = env.run(&["delete", "bob", "--styled"]);
    assert_eq!(code(&out), 1);
    assert!(
        stderr(&out).starts_with("error: icloud contacts delete asks before it deletes"),
        "{}",
        stderr(&out)
    );
    assert!(env.state.card("BOB-BERG").is_some());
    assert!(env.writes().is_empty());
    let out = env.json(&["delete", "bob", "--yes"]);
    assert_eq!(out["contact"], json!({ "id": "BOB-BERG", "name": "Bob Berg" }));
    assert!(env.state.card("BOB-BERG").is_none());
    assert_eq!(env.state.count(), 3);
    assert_eq!(env.error(&["show", "bob", "--cached"]), (1, "not_found".into()));
}

#[test]
fn exports_vcards() {
    let env = start();
    // As text, the vCards themselves; as JSON, inside the data.
    let text = env.styled(&["export"]);
    assert!(
        text.starts_with("BEGIN:VCARD\r\n") && text.ends_with("END:VCARD\r\n"),
        "{text}"
    );
    assert_eq!(text.matches("BEGIN:VCARD\r\n").count(), 4);
    assert!(
        text.contains("FN:Ann Lee\r\n") && text.contains("TEL;TYPE=CELL:+47 555 01 234\r\n"),
        "{text}"
    );
    let out = env.json(&["export", "--cached"]);
    assert_eq!(
        (out["action"].as_str(), out["count"].as_i64()),
        (Some("export"), Some(4))
    );
    assert_eq!(out["vcard"], text);
    let file = env.dir.path().join("ann.vcf");
    let out = env.json(&["export", "ann", "--cached", "--output", file.to_str().unwrap()]);
    assert_eq!(out["count"], 1);
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(
        written.contains("BDAY:1990-05-01\r\n") && written.contains("UID:ANN-LEE\r\n"),
        "{written}"
    );
}

/// `export -o` replaces a file in one step: the temporary file beside it is renamed over it, the file keeps its
/// permissions, a link still points to the file it did, and nothing is left behind.
#[test]
fn an_export_replaces_its_file_in_one_step() {
    use std::os::unix::fs::PermissionsExt;
    let env = start();
    let dir = env.dir.path().join("out");
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("contacts.vcf");
    std::fs::write(&file, "an older export").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
    let link = dir.join("link.vcf");
    std::os::unix::fs::symlink("contacts.vcf", &link).unwrap();

    env.json(&["export", "bob", "-o", link.to_str().unwrap()]);
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(
        written.starts_with("BEGIN:VCARD\r\n") && written.contains("FN:Bob Berg\r\n"),
        "{written}"
    );
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o640);
    assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
    let mut left: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, ["contacts.vcf", "link.vcf"]);

    // A new file in the directory the command is run in, named without one.
    let out = app_command(env!("CARGO_BIN_EXE_icloud"), "contacts", &env.base, env.dir.path())
        .env("FAKE_CONTACTS_QUIET", "1")
        .current_dir(&dir)
        .args(["export", "ann", "--cached", "-o", "ann.vcf"])
        .output()
        .unwrap();
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(
        std::fs::read_to_string(dir.join("ann.vcf"))
            .unwrap()
            .contains("FN:Ann Lee\r\n")
    );
}

/// A directory that cannot hold the temporary file fails the export, and the file that was there is whole: it is
/// not truncated and rewritten in place, which the file's own permissions would allow.
#[test]
fn an_export_that_cannot_be_written_leaves_the_file_as_it_was() {
    use std::os::unix::fs::PermissionsExt;
    let env = start();
    let dir = env.dir.path().join("read-only");
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("contacts.vcf");
    std::fs::write(&file, "an older export").unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    // Root writes where permissions forbid it, and the test would prove nothing: it fails rather than pass so.
    assert!(
        std::fs::write(dir.join("probe"), "").is_err(),
        "this test needs a user that permissions hold back: run the tests as a regular user, not as root"
    );

    let (status, error) = env.fails(&["export", "-o", file.to_str().unwrap()]);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(status, 1, "{error}");
    assert!(error["message"].as_str().unwrap().contains("cannot write"), "{error}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "an older export");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
}

#[test]
fn signed_out_fails_with_its_sign_in_hint() {
    let env = start();
    env.ok(&["sync"]);
    *env.state.signed_out.lock().unwrap() = true;
    for args in [&["list"][..], &["show", "ann"], &["export"], &["sync"]] {
        let (exit, e) = env.fails(args);
        assert_eq!((exit, e["code"].as_str()), (1, Some("sign_in_required")), "{args:?}");
        let hint = e["hint"].as_str().unwrap();
        assert!(hint.starts_with("run `icloud auth sign-in`"), "{hint}");
    }
    let out = env.run(&["list", "--styled"]);
    assert_eq!((code(&out), stdout(&out).as_str()), (1, ""));
    assert!(
        stderr(&out).starts_with("error: sign in to iCloud required"),
        "{}",
        stderr(&out)
    );
    // What the last sync left is still readable.
    assert_eq!(env.ok(&["list", "--cached", "--count"]), "4\n");
}

#[test]
fn refresh_counts_changes() {
    let env = start();
    assert_eq!(env.json(&["sync"]), json!({ "contacts": 4, "changed": 4 }));
    assert_eq!(env.json(&["sync"]), json!({ "contacts": 4, "changed": 0 }));
    env.state.put(json!({ "contactId": "NEW", "firstName": "Dee" }));
    assert_eq!(env.json(&["sync"]), json!({ "contacts": 5, "changed": 1 }));
    assert_eq!(env.styled(&["sync"]), "5 contacts (0 changed)\n");
    // `--count` is how many changed.
    env.state.put(json!({ "contactId": "NEWER", "firstName": "Eve" }));
    assert_eq!(env.ok(&["sync", "--count"]), "1\n");
}

/// `search QUERY` searches contacts; passing a query to `list` fails with a hint to `search`.
#[test]
fn search_takes_query_and_list_rejects_one() {
    let env = start();
    assert_eq!(names(&env.json(&["search", "acme"])), ["Acme Hardware", "Ann Lee"]);
    assert_eq!(
        env.ok(&["search", "acme", "--cached", "--ids-only"]),
        "ACME-CO\nANN-LEE\n"
    );
    assert_eq!(env.error(&["search"]), (1, "usage".into()));
    let (exit, e) = env.fails(&["list", "acme"]);
    assert_eq!((exit, e["code"].as_str()), (1, Some("usage")));
    assert!(
        e["hint"].as_str().unwrap().contains("Try: icloud contacts search"),
        "{e}"
    );
}

/// `open` runs the window's binary (the one `$ICLOUD_CONTACTS_APP` names here) in its place: with no ID, with no
/// arguments; with an ID the listings and the sources' lines give, one this computer holds, with `open` and the ID,
/// with no request to iCloud and no line said. Anything else opens nothing.
#[test]
fn open_runs_the_window_at_a_listed_id_and_opens_nothing_for_any_other() {
    let env = start();
    let app = env.dir.path().join("icloud-contacts-app");
    let marker = env.dir.path().join("ran");
    write_script(
        &app,
        &format!("#!/bin/sh\necho \"$#\" \"$@\" > '{}'\nexit 7\n", marker.display()),
    );
    let open = |args: &[&str]| {
        let file = env.dir.path().join("sources.jsonl");
        app_command(env!("CARGO_BIN_EXE_icloud"), "contacts", &env.base, env.dir.path())
            .env("ICLOUD_CONTACTS_APP", &app)
            .env("GHOST_SOURCES", &file)
            .args(args)
            .output()
            .unwrap()
    };
    // No ID: the window as the launcher opens it, with nothing fetched.
    let out = open(&["open"]);
    assert_eq!(code(&out), 7, "{}", stderr(&out));
    assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), "0");
    std::fs::remove_file(&marker).unwrap();
    assert_eq!(env.state.request_count(), 0, "open talked to iCloud");
    // Nothing fetched yet: no contact has the id.
    let out = open(&["open", "ANN-LEE"]);
    assert_eq!(icloud_app::testing::failure_code(&out), "not_found");
    env.ok(&["list"]);
    let sent = env.state.request_count();
    let (_, said) = env.said(&["search", "ann", "--cached"]);
    let said_id = said[0]["id"].as_str().unwrap();
    let id = said_id.strip_prefix("contacts:").unwrap();
    let out = open(&["open", id]);
    assert_eq!(code(&out), 7, "{}", stderr(&out));
    assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), "2 open ANN-LEE");
    std::fs::remove_file(&marker).unwrap();
    assert!(env.state.requests_since(sent).is_empty());
    // A name is no id, nor is an option or a path; an id nobody has is not found.
    for (arg, code) in [
        ("Ann Lee", "usage"),
        ("../ANN-LEE", "usage"),
        ("", "usage"),
        ("NOBODY", "not_found"),
    ] {
        assert_eq!(
            icloud_app::testing::failure_code(&open(&["open", arg])),
            code,
            "{arg:?}"
        );
    }
    assert!(!marker.exists(), "a refused id opened the window");
    // A window that cannot be started is a failure, said.
    let gone = env.dir.path().join("nowhere/icloud-contacts-app");
    let out = app_command(env!("CARGO_BIN_EXE_icloud"), "contacts", &env.base, env.dir.path())
        .env("ICLOUD_CONTACTS_APP", &gone)
        .args(["open", "ANN-LEE", "--json"])
        .output()
        .unwrap();
    assert_eq!(icloud_app::testing::failure_code(&out), "error");
    assert!(stderr(&out).contains("cannot open the app"), "{}", stderr(&out));
    // Opening is no look at a contact: the one line is `list`'s.
    assert_eq!(
        std::fs::read_to_string(env.dir.path().join("sources.jsonl"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

/// Signed out, `status` prints what it knows and exits 1; the mock session is always signed in, so here it is 0.
#[test]
fn status_counts_what_the_cache_holds() {
    let env = start();
    assert_eq!(env.json(&["status"]), json!({ "signed_in": true, "contacts": 0 }));
    env.ok(&["sync"]);
    assert_eq!(env.ok(&["status", "--count"]), "4\n");
    assert_eq!(env.styled(&["status"]), "signed in; 4 contacts on this computer\n");
}

#[test]
fn sync_reuses_startup_contacts_under_500_and_falls_back_above() {
    let env = start();
    env.ok(&["sync"]);
    let paths: Vec<String> = env
        .state
        .requests()
        .into_iter()
        .filter_map(|r| r["path"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(paths, ["/co/startup"], "small books need no /co/contacts");

    // Seed past the 500-card /co/startup page limit so /co/contacts is required.
    for i in 0..500 {
        env.state.put(json!({
            "contactId": format!("BULK-{i:04}"),
            "firstName": format!("Person{i}"),
        }));
    }
    let before = env.state.request_count();
    env.ok(&["sync"]);
    let after: Vec<String> = env
        .state
        .requests_since(before)
        .into_iter()
        .filter_map(|r| r["path"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(after, ["/co/startup", "/co/contacts"]);
    assert_eq!(env.ok(&["status", "--count"]), "504\n");
}

/// Every command the help lists has its own help, and the README names each.
#[test]
fn every_command_has_help_and_is_in_the_readme() {
    let env = start();
    let readme = include_str!("../../contacts/README.md");
    let top = env.ok(&["--help"]);
    for command in [
        "status", "list", "search", "show", "add", "edit", "delete", "export", "sync", "open",
    ] {
        assert!(top.contains(&format!("\n  {command} ")), "{command}");
        assert!(readme.contains(&format!("icloud contacts {command}")), "{command}");
    }
    let help = env.ok(&["list", "--help"]);
    assert!(help.contains("Usage: icloud contacts"), "{help}");
}

#[test]
fn sync_mirrors_contacts_to_markdown_and_prunes_deleted() {
    use std::os::unix::fs::PermissionsExt;
    let env = start();

    // --dry-run touches neither iCloud nor disk.
    let dry = env.json(&["sync", "--dry-run"]);
    assert_eq!(dry["dry_run"], true);
    assert!(!env.dir.path().join("home/Contacts/iCloud").exists());
    assert_eq!(env.state.request_count(), 0);

    // Default sync writes ~/Contacts/iCloud + _status.json while keeping data & GHOST_SOURCES backwards-compatible.
    let (raw, said) = env.said(&["sync"]);
    assert!(said.is_empty(), "sync must not write GHOST_SOURCES");
    let v = envelope(raw);
    assert_eq!(v["data"], json!({ "contacts": 4, "changed": 4 }));
    let mirror = env.dir.path().join("home/Contacts/iCloud");
    assert_eq!(v["meta"]["mirror"]["dir"], mirror.to_str().unwrap());
    assert_eq!(v["meta"]["mirror"]["written"], 4);
    assert_eq!(v["meta"]["mirror"]["removed"], 0);

    assert_eq!(std::fs::metadata(&mirror).unwrap().permissions().mode() & 0o777, 0o700);
    let status_path = mirror.join("_status.json");
    assert_eq!(
        std::fs::metadata(&status_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let status: Value = serde_json::from_str(&std::fs::read_to_string(&status_path).unwrap()).unwrap();
    assert_eq!(status["contacts"], 4);

    let md_files: Vec<_> = std::fs::read_dir(&mirror)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("md"))
        .collect();
    assert_eq!(md_files.len(), 4);
    for p in &md_files {
        assert_eq!(std::fs::metadata(p).unwrap().permissions().mode() & 0o777, 0o600);
    }

    let ann_file = md_files
        .iter()
        .find(|p| p.file_name().unwrap().to_str().unwrap().starts_with("ann-lee-"))
        .unwrap();
    let ann_md = std::fs::read_to_string(ann_file).unwrap();
    for expected in [
        "id: \"ANN-LEE\"\n",
        "name: \"Ann Lee\"\n",
        "company: \"Acme\"\n",
        "birthday: \"1990-05-01\"\n",
        "# Ann Lee\n",
        "- **work:** ann@acme.example\n",
        "- **mobile:** +1 (555) 010-0100\n",
        "Springfield",
    ] {
        assert!(ann_md.contains(expected), "{expected:?} missing in:\n{ann_md}");
    }

    let bob_file = md_files
        .iter()
        .find(|p| p.file_name().unwrap().to_str().unwrap().starts_with("bob-berg-"))
        .unwrap()
        .clone();
    assert!(
        std::fs::read_to_string(&bob_file)
            .unwrap()
            .contains("Met at the conference")
    );

    // Deleting a contact and adding a stale .md file prunes both on the next sync.
    let stale = mirror.join("stale-contact-0000000000.md");
    std::fs::write(&stale, "stale").unwrap();
    env.json(&["delete", "bob", "--yes"]);
    let v = envelope(env.ok(&["sync"]));
    assert_eq!(v["data"]["contacts"], 3);
    assert_eq!(v["meta"]["mirror"]["written"], 0);
    assert_eq!(v["meta"]["mirror"]["removed"], 2);
    assert!(!stale.exists());
    assert!(!bob_file.exists());

    // Custom --dir writes to that directory.
    let custom = env.dir.path().join("custom-contacts");
    let v = envelope(env.ok(&["sync", "--dir", custom.to_str().unwrap()]));
    assert_eq!(v["meta"]["mirror"]["dir"], custom.to_str().unwrap());
    assert_eq!(v["meta"]["mirror"]["written"], 3);
    assert!(custom.join("_status.json").is_file());

    // --no-mirror skips writing the mirror directory.
    let fresh_env = start();
    let v = envelope(fresh_env.ok(&["sync", "--no-mirror"]));
    assert_eq!(v["data"], json!({ "contacts": 4, "changed": 4 }));
    assert!(v.get("meta").is_none() || v["meta"].get("mirror").is_none(), "{v}");
    assert!(!fresh_env.dir.path().join("home/Contacts/iCloud").exists());
}
