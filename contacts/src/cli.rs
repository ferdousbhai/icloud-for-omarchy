//! The command line: `icloud contacts <command>` reads and changes the
//! iCloud contacts (the one `icloud` command mounts [`Cli`] and calls [`run`]). Output follows the shared product contract
//! ([`icloud_session::output`]): text on a terminal, the JSON envelope when
//! piped, `--json`/`--styled`/`--quiet`/`--ids-only`/`--count` to choose.
//!
//! Exit codes are Omarchy's, shared by every iCloud tool (docs/CLI.md): 0 ok,
//! 1 any failure. What kind of failure it was is the JSON `code` (`usage`,
//! `ambiguous`, `not_found`, `sign_in_required`, `offline`, ...). A failure
//! in a machine mode is `{"ok":false,"error":{"code","message","hint"?}}` on
//! one line of stderr; in text mode `error:`/`hint:` lines on stderr. Stdout
//! holds only results. From Cloud Contacts 0.5.5's `cli.rs`, `book.rs`,
//! `sources.rs` and `config.rs` (`write_replacing`).

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use clap::Subcommand;
use icloud_app::cli::{confirm, no_data_dir, other, usage, warn};
use icloud_app::page::Paging;
use icloud_app::sources::{self, How, Item};
use icloud_session::cli::EXIT_ERROR;
use icloud_session::output::{CliError, Mode, Response};
use serde_json::{Value, json};

use crate::api::SessionTransport;
use crate::error::Error;
use crate::mirror;
use crate::model::{self, Change, Contact, Field, Multi};
use crate::service::Service;
use crate::store::{Cache, Store};
use crate::vcard;

const NAME: &str = "contacts";

/// The window's app: `open` runs `icloud-contacts-app` (`icloud_app::cli::app_binary`).
const APP: &str = "icloud-contacts";

const AFTER_HELP: &str = "\
CONTACT is a contact's ID (as list --ids-only and every command's JSON give
it), `me` (your own card), its exact name (ignoring case), a unique part of
it, an email address, or a phone number (matched by its digits). An
ambiguous CONTACT lists the matches; use the ID then.

PHONE, EMAIL and URL take an optional label first: work=+1 555 0100,
home=ann@example.com, WhatsApp=+62 812. Without one, a phone is mobile, an
email home and a URL homepage.

Reading commands fetch every contact from iCloud first; --cached reads what
the last fetch left on this computer instead (no network). A change goes
straight to iCloud, and so to every device. `icloud contacts open` opens
the Contacts window; `icloud open contacts:<id>` opens it at a contact.";

/// `icloud contacts`: iCloud Contacts.
#[derive(clap::Args)]
#[command(
    about = "iCloud Contacts: list, search, show, add, edit, delete and export contacts",
    after_help = AFTER_HELP
)]
pub struct Cli {
    /// Keep the cache in DIR (default ~/.local/share/icloud-contacts).
    #[arg(long, global = true, value_name = "DIR")]
    data_dir: Option<PathBuf>,
    /// Read the cache without fetching first.
    #[arg(long, global = true)]
    cached: bool,
    #[command(subcommand)]
    command: Command,
}

/// The fields `add` and `edit` set. An empty value removes the field.
#[derive(clap::Args)]
struct Fields {
    /// First name ("" removes it).
    #[arg(long, value_name = "NAME")]
    first: Option<String>,
    /// Middle name ("" removes it).
    #[arg(long, value_name = "NAME")]
    middle: Option<String>,
    /// Last name ("" removes it).
    #[arg(long, value_name = "NAME")]
    last: Option<String>,
    /// Nickname ("" removes it).
    #[arg(long, value_name = "NAME")]
    nickname: Option<String>,
    /// Company ("" removes it).
    #[arg(long, value_name = "NAME")]
    company: Option<String>,
    /// Job title ("" removes it).
    #[arg(long, value_name = "TEXT")]
    job_title: Option<String>,
    /// Department ("" removes it).
    #[arg(long, value_name = "TEXT")]
    department: Option<String>,
    /// YYYY-MM-DD, or MM-DD without a year.
    #[arg(long, value_name = "DATE")]
    birthday: Option<String>,
    /// Notes ("" removes them).
    #[arg(long, value_name = "TEXT")]
    notes: Option<String>,
    /// Add a phone number (repeatable).
    #[arg(long = "phone", value_name = "PHONE")]
    phones: Vec<String>,
    /// Add an email address (repeatable).
    #[arg(long = "email", value_name = "EMAIL")]
    emails: Vec<String>,
    /// Add a URL (repeatable).
    #[arg(long = "url", value_name = "URL")]
    urls: Vec<String>,
    /// A street address, `[LABEL=]STREET;CITY;STATE;POSTAL CODE;COUNTRY` (parts may be left empty; repeatable).
    /// On edit the addresses given replace the card's.
    #[arg(long = "address", value_name = "ADDRESS")]
    addresses: Vec<String>,
}

#[derive(Subcommand)]
enum Command {
    /// Whether iCloud is signed in, and what the cache holds (no request to iCloud)
    ///
    /// Signed out, it prints the same data and exits 1.
    Status,
    /// Every contact, or those matching QUERY, sorted by last name
    ///
    /// QUERY matches a name, nickname, company or email, or (digits only)
    /// a phone number.
    List {
        /// Only the contacts matching this (a name, nickname, company or email; digits match phone numbers).
        #[arg(value_name = "QUERY")]
        query: Option<String>,
        /// How many contacts a page.
        #[arg(long, short = 'n', default_value_t = 50)]
        limit: usize,
        #[command(flatten)]
        paging: Paging,
    },
    /// The contacts matching QUERY (a name, nickname, company or email; digits match phone numbers)
    Search {
        /// What to look for: a name, nickname, company or email; digits match phone numbers.
        #[arg(value_name = "QUERY")]
        query: String,
        /// How many contacts a page.
        #[arg(long, short = 'n', default_value_t = 25)]
        limit: usize,
        #[command(flatten)]
        paging: Paging,
    },
    /// One contact, with everything it holds
    Show {
        /// The contact: its ID, `me`, a name or a unique part of one, an email, or a phone number.
        #[arg(value_name = "CONTACT")]
        contact: String,
    },
    /// Add a contact
    ///
    /// It needs a name, a company, a phone or an email.
    Add {
        #[command(flatten)]
        fields: Fields,
        /// Show it as a company (by --company, not a person's name).
        #[arg(long)]
        is_company: bool,
        /// Say what would be added, and add nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Change a contact's fields, add phones, emails and URLs, or remove them
    ///
    /// What it does not name stays as it is, including what this tool does
    /// not show (photo, social profiles, related names, dates). An empty
    /// value (--nickname "") removes a field. A contact another device
    /// changed meanwhile keeps that change wherever this edit did not name
    /// the same field.
    Edit {
        /// The contact: its ID, `me`, a name or a unique part of one, an email, or a phone number.
        #[arg(value_name = "CONTACT")]
        contact: String,
        #[command(flatten)]
        fields: Fields,
        /// Remove a phone number, matched by its digits (repeatable).
        #[arg(long = "remove-phone", value_name = "PHONE")]
        remove_phones: Vec<String>,
        /// Remove an email address (repeatable).
        #[arg(long = "remove-email", value_name = "EMAIL")]
        remove_emails: Vec<String>,
        /// Remove a URL (repeatable).
        #[arg(long = "remove-url", value_name = "URL")]
        remove_urls: Vec<String>,
        /// Remove every street address.
        #[arg(long, conflicts_with = "addresses")]
        no_address: bool,
        /// Say what would change, and change nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Delete a contact, on every device
    ///
    /// iCloud has no Recently Deleted for contacts (only icloud.com's Data
    /// Recovery brings an earlier address book back). Asks in text mode on a
    /// terminal (stdin and stdout); anywhere else --yes is required (a usage
    /// error, exit 1, otherwise).
    Delete {
        /// The contact: its ID, `me`, a name or a unique part of one, an email, or a phone number.
        #[arg(value_name = "CONTACT")]
        contact: String,
        /// Do not ask; required when nobody can be asked (not a terminal, or a machine output mode).
        #[arg(long, short)]
        yes: bool,
        /// Say what would be deleted, and delete nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Write contacts as vCard 3.0: every one, or those named
    ///
    /// To --output FILE, or to stdout: the vCards themselves in text mode
    /// (--styled when piped), inside the JSON otherwise. Photos are not
    /// included.
    Export {
        /// The contacts to export (as for show); none: every one.
        #[arg(value_name = "CONTACT")]
        contacts: Vec<String>,
        /// Write to this file instead of stdout.
        #[arg(long, short, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Fetch every contact into this computer's cache and mirror them as Markdown (--count prints how many changed)
    Sync {
        /// Mirror directory (default ~/Contacts/iCloud).
        #[arg(long, value_name = "PATH", conflicts_with = "no_mirror")]
        dir: Option<PathBuf>,
        /// Update only the JSON cache; do not write the Markdown mirror.
        #[arg(long)]
        no_mirror: bool,
        /// Say what would be fetched, and fetch nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Open the Contacts window, at a contact when given its ID
    ///
    /// With no ID: the window, as the app launcher opens it. With one: the
    /// window at that contact (in the window already open when there is
    /// one), which must be one of those the last fetch left on this
    /// computer (no request to iCloud). An ID not written as one is refused
    /// (usage) and one no contact has is not_found: neither opens anything.
    /// A name or a number is not taken. The window runs in this command's
    /// place.
    Open {
        /// The contact's ID, as list --ids-only prints it.
        #[arg(value_name = "CONTACT_ID")]
        id: Option<String>,
    },
}

/// A failure: the contract's error object and exit code.
type Failure = CliError;

type Outcome = Result<Response, Failure>;

/// An error as the contract's code, message and hint: icloud-session's as
/// every iCloud tool reports them, the rest `error`.
pub fn failure(e: &Error) -> Failure {
    match e {
        Error::Session(e) => icloud_app::cli::session_failure(e),
        e @ (Error::Refused { .. } | Error::Other(_)) => other(e.to_string()),
    }
}

fn failed(e: Error) -> Failure {
    failure(&e)
}

fn file(e: io::Error) -> Failure {
    other(e.to_string())
}

/// "1 contact", "N contacts".
fn contacts(n: usize) -> String {
    match n {
        1 => "1 contact".into(),
        n => format!("{n} contacts"),
    }
}

/// Whether `id` is written as a contact's ID is: what iCloud names a card
/// by, visible ASCII with nothing a shell or a path reads.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._:@+=~".contains(&b))
}

/// Runs `icloud contacts` with what `icloud` parsed, in `mode`, and returns the exit code.
pub fn run(args: Cli, mode: Mode) -> u8 {
    // Needs no data directory: the window finds its own.
    if let Command::Open { id: None } = args.command {
        return icloud_app::cli::open_app(APP).report(mode);
    }
    let transport = SessionTransport::default();
    let result = (|| {
        let dir = args.data_dir.or_else(Store::default_dir).ok_or_else(no_data_dir)?;
        let cli = Ctx {
            mode,
            cached: args.cached,
            svc: Service::new(&transport, Store::new(dir)),
        };
        cli.dispatch(args.command)
    })();
    match result {
        Ok(resp) => resp.print(mode),
        Err(e) => e.report(mode),
    }
}

struct Ctx<'a> {
    mode: Mode,
    cached: bool,
    svc: Service<'a>,
}

impl Ctx<'_> {
    fn dispatch(&self, command: Command) -> Outcome {
        match command {
            Command::Status => self.status(),
            Command::List { query, limit, paging } => self.list(query.as_deref(), limit, &paging),
            Command::Search { query, limit, paging } => self.list(Some(&query), limit, &paging),
            Command::Show { contact } => self.show(&contact),
            Command::Add { fields, is_company, .. } => self.add(fields, is_company),
            Command::Edit {
                contact,
                fields,
                remove_phones,
                remove_emails,
                remove_urls,
                no_address,
                dry_run: _,
            } => {
                // Removals first: one matches a value whatever its label, so
                // after the additions it would take away the value added
                // again under another label (how a label is changed).
                let mut changes = Vec::new();
                for (m, values) in [
                    (Multi::Phone, remove_phones),
                    (Multi::Email, remove_emails),
                    (Multi::Url, remove_urls),
                ] {
                    changes.extend(values.into_iter().map(|v| Change::Remove(m, v)));
                }
                if no_address {
                    changes.push(Change::Addresses(Vec::new()));
                }
                changes.extend(self::changes(fields)?);
                self.edit(&contact, changes)
            }
            Command::Delete { contact, yes, .. } => self.delete(&contact, yes),
            Command::Export { contacts, output } => self.export(&contacts, output),
            Command::Sync { dir, no_mirror, .. } => self.refresh(dir, no_mirror),
            Command::Open { id } => self.open(id.as_deref().unwrap_or_default()),
        }
    }

    /// The contacts after a fetch (or as the last fetch left them with
    /// `--cached`).
    fn fresh(&self) -> Result<Cache, Failure> {
        if self.cached {
            let cache = self.svc.cache().map_err(failed)?;
            if let Some(cached_dsid) = cache.account.as_deref()
                && let Ok(st) = icloud_session::status()
                && st.signed_in
                && st.dsid.as_deref().is_some_and(|d| !d.is_empty() && d != cached_dsid)
            {
                return Ok(Cache::default());
            }
            Ok(cache)
        } else {
            Ok(self.svc.sync().map_err(failed)?.1)
        }
    }

    fn status(&self) -> Outcome {
        let status = icloud_session::status().map_err(|e| icloud_app::cli::session_failure(&e))?;
        let held = self.svc.cache().map_err(failed)?.contacts.len();
        let human = if status.signed_in {
            format!("signed in; {} on this computer", contacts(held))
        } else {
            format!("not signed in; {} on this computer", contacts(held))
        };
        let resp = Response::new(
            json!({ "signed_in": status.signed_in, "contacts": held }),
            human.clone(),
        )
        .human(human)
        .count(held);
        Ok(if status.signed_in { resp } else { resp.exit(EXIT_ERROR) })
    }

    fn list(&self, query: Option<&str>, limit: usize, paging: &Paging) -> Outcome {
        let cache = self.fresh()?;
        let parsed = query.map(crate::model::ContactQuery::new);
        let matching: Vec<&Contact> = cache
            .contacts
            .iter()
            .filter(|c| parsed.as_ref().is_none_or(|q| q.matches(c)))
            .collect();
        let page = paging.page(matching, limit)?;
        let rows = &page.items;
        let data: Vec<Value> = rows.iter().map(|c| contact_json(c, cache.is_me(c))).collect();
        let ids: Vec<String> = rows.iter().map(|c| c.id().to_owned()).collect();
        let mut human = if rows.is_empty() {
            "No contacts.".to_string()
        } else {
            rows.iter().map(|c| line(c)).collect::<String>().trim_end().to_string()
        };
        let summary = if let Some(next) = &page.next {
            human.push_str(&format!(
                "\nShowing {} of {} (pass --page-token {next} for more)",
                rows.len(),
                contacts(page.total)
            ));
            format!("showing {} of {}", rows.len(), contacts(page.total))
        } else {
            contacts(rows.len())
        };
        sources::say(NAME, How::Listed, rows.iter().map(|c| source(c)));
        Ok(page.meta(Response::new(data, summary).human(human).ids(ids)))
    }

    fn show(&self, query: &str) -> Outcome {
        let cache = self.fresh()?;
        let c = resolve(&cache, query)?;
        sources::say(NAME, How::Read, [source(c)]);
        let me = cache.is_me(c);
        Ok(Response::new(contact_json(c, me), c.display_name())
            .human(detail(c, me).trim_end())
            .ids(vec![c.id().to_owned()]))
    }

    fn add(&self, fields: Fields, is_company: bool) -> Outcome {
        let mut changes = changes(fields)?;
        // Empty values mean "remove", which a new card has nothing to.
        changes.retain(|c| !matches!(c, Change::Set(_, v) if v.is_empty()));
        if !model::names_someone(&changes) {
            return Err(usage(
                "add needs a name (--first, --last, --company, ...), a --phone or an --email",
            ));
        }
        if is_company && !changes.iter().any(|c| matches!(c, Change::Set(Field::Company, _))) {
            return Err(usage("--is-company needs --company"));
        }
        let saved = self.svc.add(&changes, is_company).map_err(failed)?;
        Ok(done(
            "add",
            &saved.value,
            false,
            &format!("Added {}", saved.value.display_name()),
            saved.warning,
        ))
    }

    fn edit(&self, query: &str, changes: Vec<Change>) -> Outcome {
        if changes.is_empty() {
            return Err(usage(
                "edit needs a field to set (--last, --phone, --remove-email, ...)",
            ));
        }
        let cache = self.fresh()?;
        let c = resolve(&cache, query)?;
        let me = cache.is_me(c);
        let saved = self.svc.update(c, &changes).map_err(failed)?;
        Ok(done(
            "edit",
            &saved.value,
            me,
            &format!("Changed {}", saved.value.display_name()),
            saved.warning,
        ))
    }

    fn delete(&self, query: &str, yes: bool) -> Outcome {
        let cache = self.fresh()?;
        let c = resolve(&cache, query)?;
        let name = c.display_name();
        confirm(
            self.mode,
            "icloud contacts delete",
            yes,
            &format!("Delete {name} from iCloud, on every device?"),
        )?;
        let warning = self.svc.delete(c).map_err(failed)?;
        let mut data = json!({ "action": "delete", "contact": { "id": c.id(), "name": name } });
        warn(&mut data, warning);
        Ok(Response::new(data, format!("Deleted {name}")).ids(vec![c.id().to_owned()]))
    }

    fn export(&self, queries: &[String], output: Option<PathBuf>) -> Outcome {
        let cache = self.fresh()?;
        let chosen: Vec<&Contact> = if queries.is_empty() {
            cache.contacts.iter().collect()
        } else {
            queries.iter().map(|q| resolve(&cache, q)).collect::<Result<_, _>>()?
        };
        let text: String = chosen.iter().map(|c| vcard::card(c)).collect();
        let count = chosen.len();
        let ids: Vec<String> = chosen.iter().map(|c| c.id().to_owned()).collect();
        // The cards of the contacts it names, on its output: each shown in full. A whole book's, or a file's, are not.
        if output.is_none() && !queries.is_empty() {
            sources::say(NAME, How::Read, chosen.iter().map(|c| source(c)));
        }
        let resp = match output {
            Some(path) => {
                // In one step: a write that fails leaves a file already there whole.
                write_replacing(&path, text.as_bytes())
                    .map_err(|e| other(format!("cannot write {}: {e}", path.display())))?;
                Response::new(
                    json!({ "action": "export", "count": count, "file": path }),
                    format!("Wrote {} to {}", contacts(count), path.display()),
                )
            }
            // Text mode into a pipe or a file (`--styled`): the vCards as
            // they are, CRLF line ends and all.
            None if self.mode == Mode::Human && !io::stdout().is_terminal() => {
                io::stdout().write_all(text.as_bytes()).map_err(file)?;
                return Ok(Response::silent());
            }
            None => {
                let human = text.replace('\r', "");
                Response::new(
                    json!({ "action": "export", "count": count, "vcard": text }),
                    format!("Exported {}", contacts(count)),
                )
                .human(human.trim_end())
            }
        };
        Ok(resp.ids(ids))
    }

    fn refresh(&self, dir: Option<PathBuf>, no_mirror: bool) -> Outcome {
        let (report, cache) = self.svc.sync().map_err(failed)?;
        let mirror = if no_mirror {
            None
        } else if let Some(target) = dir.or_else(mirror::default_dir) {
            let m = mirror::sync_dir(&target, &cache).map_err(|e| {
                CliError::new(
                    "io",
                    EXIT_ERROR,
                    format!("cannot mirror contacts to {}: {e}", target.display()),
                )
            })?;
            Some(m)
        } else {
            None
        };
        let mut resp = Response::new(
            json!({ "contacts": report.contacts, "changed": report.changed }),
            format!("Synced: {} changed", report.changed),
        )
        .human(format!("{} ({} changed)", contacts(report.contacts), report.changed))
        .count(report.changed);
        if let Some(m) = mirror {
            resp = resp.meta(
                "mirror",
                json!({ "dir": m.dir, "written": m.written, "removed": m.removed }),
            );
        }
        Ok(resp)
    }

    /// `open ID`: the window at that contact, in this process's place
    /// ([`Command::Open`]). Returns only to say why not: an id that is none,
    /// a contact this computer does not hold, or a window that cannot be
    /// started.
    fn open(&self, id: &str) -> Outcome {
        if !valid_id(id) {
            return Err(usage(format!("`open` takes a contact's ID, and {id:?} is not one"))
                .hint("IDs are as `icloud contacts list --ids-only` prints them"));
        }
        if self.svc.cache().map_err(failed)?.get(id).is_none() {
            return Err(
                CliError::new("not_found", EXIT_ERROR, format!("no contact has the ID {id}"))
                    .hint("`icloud contacts list` fetches the contacts and prints their IDs"),
            );
        }
        Err(icloud_app::cli::open_app_at(APP, id))
    }
}

/// What a command showed of a contact, for [`sources::say`]: the name the
/// list shows it under, the organisation it is of, and its first phone
/// numbers and email addresses.
fn source(c: &Contact) -> Item {
    /// The numbers and the addresses of a contact that are said, of each.
    const FEW: usize = 3;
    let title = c.display_name();
    // A company card is shown under its company's name already.
    let company = c.field(Field::Company).trim();
    let from = if company == title { "" } else { company };
    let text = [Multi::Phone, Multi::Email]
        .into_iter()
        .flat_map(|m| c.values(m).into_iter().take(FEW))
        .map(|l| l.value.trim().to_owned())
        .filter(|v| !v.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    Item {
        id: c.id().to_owned(),
        from: from.to_owned(),
        title,
        at: None,
        text,
    }
}

/// Writes a file the person asked for (an export) in one step: a temporary file beside it, synced to disk, then
/// renamed over it, so that a write that fails or is cut short leaves the file that was there as it was. A directory
/// that cannot hold the temporary file fails the write; the file is never truncated and rewritten in place instead.
///
/// The file keeps the permissions it had, and a new one gets what the umask gives any new file: it is the person's
/// own, not this tool's private data. A link is followed, so the file it points to is the one replaced, and what is
/// no regular file (`/dev/stdout`, a pipe) is written straight to, as nothing of it can be lost.
pub fn write_replacing(path: &Path, contents: &[u8]) -> io::Result<()> {
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let existing = std::fs::metadata(&target).ok();
    if existing.as_ref().is_some_and(|m| !m.is_file()) {
        return std::fs::OpenOptions::new()
            .write(true)
            .open(&target)?
            .write_all(contents);
    }
    let dir = match target.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let name = target.file_name().ok_or_else(|| io::Error::other("not a file name"))?;
    // Hidden, and unique per call: concurrent exports to one file each write their own.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(
        ".tmp-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let tmp = dir.join(tmp_name);
    let written = (|| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        if let Some(existing) = &existing {
            file.set_permissions(existing.permissions())?;
        }
        file.write_all(contents)?;
        // On disk before the rename: a power cut then leaves the old file or the whole new one, not an empty one.
        file.sync_all()?;
        std::fs::rename(&tmp, &target)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return written;
    }
    // The rename itself is in the directory; a file system that cannot sync one has still renamed.
    let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    Ok(())
}

/// What `add` and `edit` answer: the contact as saved.
fn done(action: &str, c: &Contact, me: bool, text: &str, warning: Option<String>) -> Response {
    let mut data = json!({ "action": action, "contact": contact_json(c, me) });
    warn(&mut data, warning);
    Response::new(data, text.to_string()).ids(vec![c.id().to_owned()])
}

/// The changes `fields` asks for, checked.
fn changes(f: Fields) -> Result<Vec<Change>, Failure> {
    let mut out = Vec::new();
    let birthday = f
        .birthday
        .map(|b| model::parse_birthday(&b))
        .transpose()
        .map_err(usage)?;
    for (field, v) in [
        (Field::First, f.first),
        (Field::Middle, f.middle),
        (Field::Last, f.last),
        (Field::Nickname, f.nickname),
        (Field::Company, f.company),
        (Field::JobTitle, f.job_title),
        (Field::Department, f.department),
        (Field::Birthday, birthday),
    ] {
        if let Some(v) = v {
            out.push(Change::Set(field, v.trim().to_owned()));
        }
    }
    if let Some(n) = f.notes {
        out.push(Change::Set(Field::Notes, n));
    }
    for (m, values) in [(Multi::Phone, f.phones), (Multi::Email, f.emails), (Multi::Url, f.urls)] {
        for v in values {
            let l = model::parse_labeled(&v, m.default_label());
            m.check(&l.value).map_err(usage)?;
            out.push(Change::Add(m, l));
        }
    }
    if !f.addresses.is_empty() {
        let list = f.addresses.iter().map(|a| parse_address(a)).collect::<Result<_, _>>()?;
        out.push(Change::Addresses(list));
    }
    Ok(out)
}

/// `[LABEL=]STREET;CITY;STATE;POSTAL CODE;COUNTRY`, the label HOME unless given.
fn parse_address(s: &str) -> Result<model::Address, Failure> {
    let l = model::parse_labeled(s, "HOME");
    let parts: Vec<&str> = l.value.split(';').map(str::trim).collect();
    if parts.len() > 5 {
        return Err(usage(format!(
            "\"{s}\" has more than five parts: STREET;CITY;STATE;POSTAL CODE;COUNTRY"
        )));
    }
    if parts.iter().all(|p| p.is_empty()) {
        return Err(usage(format!(
            "\"{s}\" is no address: STREET;CITY;STATE;POSTAL CODE;COUNTRY"
        )));
    }
    let part = |i: usize| parts.get(i).map(|p| p.to_string()).unwrap_or_default();
    Ok(model::Address {
        label: l.label,
        street: part(0),
        city: part(1),
        state: part(2),
        postal_code: part(3),
        country: part(4),
        country_code: String::new(),
    })
}

/// Finds a contact by ID or `me`, else by name (ignoring case), email or
/// phone number, else by a unique part of its name.
fn resolve<'c>(cache: &'c Cache, query: &str) -> Result<&'c Contact, Failure> {
    let q = query.trim();
    if let Some(c) = cache.get(q) {
        return Ok(c);
    }
    if q.eq_ignore_ascii_case("me") {
        return cache.contacts.iter().find(|c| cache.is_me(c)).ok_or_else(|| {
            CliError::new("not_found", EXIT_ERROR, "no \"me\" card in iCloud").hint("set My Card on an Apple device")
        });
    }
    let f = model::fold(q);
    let all = &cache.contacts;
    let pick = |keep: &dyn Fn(&Contact) -> bool| all.iter().filter(|c| keep(c)).collect::<Vec<_>>();
    let mut matches = pick(&|c| model::fold(&c.display_name()) == f || model::fold(&c.person_name()) == f);
    if matches.is_empty() && q.contains('@') {
        matches = pick(&|c| c.values(Multi::Email).iter().any(|e| Multi::Email.matches(&e.value, q)));
    }
    let d = model::digits(q);
    if matches.is_empty() && d.len() >= 3 && !q.chars().any(char::is_alphabetic) {
        // By the number's tail, so +1 555 0100 finds 555-0100 and the reverse.
        matches = pick(&|c| {
            c.values(Multi::Phone).iter().any(|p| {
                let pd = model::digits(&p.value);
                pd.ends_with(&d) || model::same_number(&p.value, q)
            })
        });
    }
    if matches.is_empty() && !f.is_empty() {
        matches = pick(&|c| model::fold(&c.display_name()).contains(&f));
    }
    match matches.as_slice() {
        [c] => Ok(c),
        [] => Err(
            CliError::new("not_found", EXIT_ERROR, format!("no contact matches \"{query}\""))
                .hint("`icloud contacts search QUERY` searches names, companies, emails and phone numbers"),
        ),
        many => Err(CliError::new(
            "ambiguous",
            EXIT_ERROR,
            format!("\"{query}\" matches {} contacts", many.len()),
        )
        .hint(format!(
            "name one exactly or use its ID:{}",
            many.iter()
                .take(20)
                .map(|c| format!("\n  {}  ({})", c.display_name(), c.id()))
                .collect::<String>()
        ))),
    }
}

fn labeled_json(ls: Vec<model::Labeled>) -> Value {
    json!(
        ls.into_iter()
            .map(|l| json!({ "label": model::label_display(&l.label), "value": l.value }))
            .collect::<Vec<_>>()
    )
}

fn opt(s: &str) -> Value {
    if s.is_empty() { Value::Null } else { json!(s) }
}

/// A contact as `list` and `show` give it.
fn contact_json(c: &Contact, me: bool) -> Value {
    let addresses: Vec<Value> = c
        .addresses()
        .into_iter()
        .map(|a| {
            json!({
                "label": model::label_display(&a.label),
                "street": opt(&a.street),
                "city": opt(&a.city),
                "state": opt(&a.state),
                "postal_code": opt(&a.postal_code),
                "country": opt(&a.country),
                "country_code": opt(&a.country_code),
            })
        })
        .collect();
    let birthday = c.field(Field::Birthday);
    json!({
        "id": c.id(),
        "name": c.display_name(),
        "first": opt(c.field(Field::First)),
        "middle": opt(c.field(Field::Middle)),
        "last": opt(c.field(Field::Last)),
        "nickname": opt(c.field(Field::Nickname)),
        "company": opt(c.field(Field::Company)),
        "job_title": opt(c.field(Field::JobTitle)),
        "department": opt(c.field(Field::Department)),
        "is_company": c.is_company(),
        "me": me,
        "phones": labeled_json(c.values(Multi::Phone)),
        "emails": labeled_json(c.values(Multi::Email)),
        "urls": labeled_json(c.values(Multi::Url)),
        "addresses": addresses,
        "birthday": opt(&model::birthday_display(birthday)),
        "notes": opt(c.field(Field::Notes)),
        "has_photo": c.has_photo(),
    })
}

/// One line of `list`.
fn line(c: &Contact) -> String {
    let mut extra = Vec::new();
    let company = c.field(Field::Company);
    if !company.is_empty() && !c.is_company() {
        extra.push(company.to_owned());
    }
    if let Some(p) = c.values(Multi::Phone).into_iter().next() {
        extra.push(p.value);
    }
    if let Some(e) = c.values(Multi::Email).into_iter().next() {
        extra.push(e.value);
    }
    if extra.is_empty() {
        format!("{}\n", c.display_name())
    } else {
        format!("{}  ({})\n", c.display_name(), extra.join(", "))
    }
}

fn detail(c: &Contact, me: bool) -> String {
    let mut out = format!("{}{}\n", c.display_name(), if me { "  (me)" } else { "" });
    let row = |out: &mut String, label: &str, value: &str| {
        if !value.is_empty() {
            *out += &format!("  {:<11}{value}\n", format!("{label}:"));
        }
    };
    let job = c.work(", ");
    row(&mut out, "nickname", c.field(Field::Nickname));
    row(&mut out, "work", &job);
    for (m, noun) in [(Multi::Phone, "phone"), (Multi::Email, "email"), (Multi::Url, "url")] {
        for l in c.values(m) {
            row(
                &mut out,
                noun,
                &format!("{}  ({})", l.value, model::label_display(&l.label)),
            );
        }
    }
    for a in c.addresses() {
        let place = [a.street.replace('\n', ", "), a.city, a.state, a.postal_code, a.country]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        row(
            &mut out,
            "address",
            &format!("{place}  ({})", model::label_display(&a.label)),
        );
    }
    row(&mut out, "birthday", &model::birthday_display(c.field(Field::Birthday)));
    row(&mut out, "id", c.id());
    let notes = c.field(Field::Notes);
    if !notes.is_empty() {
        out += "\n";
        for l in notes.lines() {
            out += &format!("  {l}\n");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cli_definition_is_consistent() {
        use clap::Args as _;
        Cli::augment_args(clap::Command::new("contacts")).debug_assert();
    }

    /// The codes and hints are the shared ones, and every failure carries exit 1: the code tells them apart.
    #[test]
    fn failures_use_the_shared_codes_exits_and_hints() {
        use icloud_session::Error as S;
        let code = |e: Error| {
            let f = failure(&e);
            (f.code, f.exit)
        };
        // icloud-session's failures read as in every iCloud tool.
        assert_eq!(code(S::Network("x".into()).into()), ("network".into(), 1));
        let rejected = failure(&Error::from(S::Http {
            status: 421,
            body: String::new(),
        }));
        assert_eq!((rejected.code.as_str(), rejected.exit), ("session_rejected", 1));
        assert_eq!(rejected.hint, Some(icloud_app::cli::sign_in_hint()));
        // Contacts' own.
        let refused = Error::Refused {
            code: 412,
            message: "x".into(),
        };
        assert_eq!(code(refused), ("error".into(), 1));
        assert_eq!(code(Error::Other("x".into())), ("error".into(), 1));
    }

    #[test]
    fn an_id_is_visible_ascii_and_never_reads_as_an_option() {
        for id in ["1F2E3D4C-0000-4000-8000-000000000000", "ANN-LEE", "a.b_c:d@e+f=g~h"] {
            assert!(valid_id(id), "{id}");
        }
        let long = "A".repeat(201);
        for id in ["", "--help", "-x", "Ann Lee", "a/b", "a;b", "a\nb", "é", long.as_str()] {
            assert!(!valid_id(id), "{id:?}");
        }
    }
}
