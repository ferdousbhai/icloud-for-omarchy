//! The command line: the arguments, and each command's run. From cloud-mail v0.9.0
//! `crates/cloudmail/src/cli.rs` and `main.rs`; the commands themselves are in [`crate::mail`] and
//! [`crate::drafts`].
//!
//! Output follows the shared product contract ([`icloud_session::output`]): text on a terminal, the JSON
//! envelope when piped, `--json`/`--styled`/`--quiet`/`--ids-only`/`--count` to choose. A failure in a machine
//! mode is `{"ok":false,"error":{"code","message","hint"?}}` on one line of stderr; stdout holds only results.
//! Exit codes are 0 and 1: the error's `code` says what failed.

use std::path::PathBuf;

use clap::{Args as ClapArgs, Parser, Subcommand, ValueEnum};
use icloud_session::cli::EXIT_ERROR;
use icloud_session::output::{self, CliError, Mode, OutputFlags, Response};

use crate::error::Error;
use crate::service::Mail;
use crate::{drafts, mail, search};

const AFTER_HELP: &str = "\
IDs: a thread is t…, a message t…/m… (in `thread read`), an attachment a…,
a draft draft:<number>. They are what the commands print; a changed draft
gets a new ID, which `draft edit` prints.

Sending: compose, reply and draft send send mail at once, without asking.
Write a draft (draft create) unless the person asked for it to be sent.

Nothing is kept on this computer: every command asks iCloud. A file being
attached passes through a private temporary file, removed at once.

Output: human-readable text on a terminal, a JSON envelope
{\"ok\":true,\"data\",\"summary\",\"meta\"?} when piped. --json forces the
envelope, --styled text, --quiet prints only the data, --ids-only the ids
(threads' for the lists and search, messages' for thread read,
attachments' for attachment list, drafts' for the draft commands, addresses
for addresses), --count the number of results. Flags combine:
ids-only > count > quiet > json > styled. A failure prints nothing on
stdout: it is {\"ok\":false,\"error\":{\"code\",\"message\",\"hint\"?}} on one
line of stderr, or error:/hint: lines on stderr in text mode. watch prints
one JSON object a line instead, and attachment save -o - and raw the bytes.

Exit codes: 0 ok; 1 any failure, or a command given several IDs that
failed for some of them (the data says which: failed). The error's code
says what failed:
  usage                 bad arguments, an ID of the wrong kind, an address
                        that is not yours, a draft iCloud Mail must change
  sign_in_required      run icloud-session sign-in
  session_rejected      iCloud keeps refusing the session although
                        icloud-sessiond still holds it: sign in again
  not_found             the thread, message, draft or attachment is gone
  cancelled             the question was answered no
  offline, network, session_service (icloud-sessiond unreachable),
  keyring_unavailable (unlock the keyring holding the session),
  bad_response (iCloud answered with something unreadable), http (iCloud
  refused the request: a 5xx says it has trouble), io, error";

#[derive(Parser)]
#[command(
    name = "icloud-mail",
    version,
    about = "iCloud Mail from the command line: read, search, reply, draft and send.",
    after_help = AFTER_HELP
)]
struct Args {
    #[command(flatten)]
    out: OutputFlags,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List threads in the Inbox, newest first
    ///
    /// JSON: [{id, subject, folder, snippet, from: {name, email} | null, to_address: null, message_count,
    /// unread, has_attachments, last_at (Unix ms)}]; meta: {folder, next_before?} (next_before: pass it as
    /// --before for the next page).
    ///
    /// Examples:
    ///   icloud-mail inbox
    ///   icloud-mail inbox --unread --limit 10
    #[command(after_help = AFTER_HELP, verbatim_doc_comment)]
    Inbox(ListArgs),
    /// List archived threads
    ///
    /// JSON and flags as inbox.
    #[command(after_help = AFTER_HELP)]
    Archive(ListArgs),
    /// List threads of sent mail
    ///
    /// JSON and flags as inbox.
    #[command(after_help = AFTER_HELP)]
    Sent(ListArgs),
    /// List threads in any mailbox, or in all three
    #[command(subcommand)]
    Threads(ThreadsCommand),
    /// Search the Inbox, the Archive and Sent, by words and refinements
    ///
    /// iCloud Mail finds one text in one field a request, so each of the words, --from, --to, --subject and
    /// --exact is a request and a thread must be found by all; --any is a request a word; --none leaves out
    /// what its words find. --from finds whole names and addresses, not parts of one, and the words of
    /// --exact are found in any order (the summary and meta.notes say so).
    ///
    /// JSON: threads as inbox gives them; meta: {query, refinements?: {from, to, subject, exact, any, none,
    /// date_since, date_before, in, attachment}, notes?: [text]}.
    ///
    /// Examples:
    ///   icloud-mail search ferry tickets
    ///   icloud-mail search --from ann@example.com --date last_30_days
    ///   icloud-mail search invoice --attachment pdfs --in archive
    #[command(after_help = AFTER_HELP, verbatim_doc_comment)]
    Search(SearchArgs),
    /// Read or change one or more threads
    #[command(subcommand)]
    Thread(ThreadCommand),
    /// Write and send a new message, at once
    ///
    /// The text comes from -m, --message-file, or stdin when it is piped; at a terminal with none of them
    /// $VISUAL or $EDITOR opens. Sent without asking: use `draft create` unless the person asked for it to
    /// be sent, and --dry-run to see what would go.
    ///
    /// JSON: {thread_id: null}; with --dry-run {dry_run: true, request: {from?, to, cc, bcc, subject, text,
    /// attachments?: [{filename, mime_type, size}]}}.
    ///
    /// Examples:
    ///   icloud-mail compose --to ann@example.com --subject "Ferry" -m "Two for the 9:10." --dry-run
    ///   icloud-mail compose --to ann@example.com --subject "Plan" --message-file plan.txt --attach plan.pdf
    #[command(after_help = AFTER_HELP, verbatim_doc_comment)]
    Compose(ComposeArgs),
    /// Reply to the latest incoming message in a thread, at once
    ///
    /// Addressed to who wrote it (its Reply-To when it has one), from the address of yours it came to, with
    /// the message quoted below your text and the reply headers that keep it in the conversation. Sent
    /// without asking: use `draft create --reply-to` unless the person asked for it to be sent.
    ///
    /// JSON: {thread_id}; with --dry-run as compose (the request also names reply_to_message_id).
    ///
    /// Examples:
    ///   icloud-mail reply teyJmIjoiSU5CT1giLCJ0IjoiNDEifQ -m "Friday it is." --dry-run
    #[command(after_help = AFTER_HELP, verbatim_doc_comment)]
    Reply(ReplyArgs),
    /// Write a message without sending it: a draft you read, change and send, here or in iCloud Mail
    #[command(subcommand)]
    Draft(DraftCommand),
    /// List or save attachments
    #[command(subcommand)]
    Attachment(AttachmentCommand),
    /// Download a message as it was sent (.eml)
    ///
    /// To stdout when it is piped, or to -o FILE. JSON (with -o FILE): {id, path, size}.
    ///
    /// Examples:
    ///   icloud-mail raw <message-id> -o message.eml
    #[command(after_help = AFTER_HELP, verbatim_doc_comment)]
    Raw(RawArgs),
    /// The addresses the account sends from, its usual one first
    ///
    /// JSON: [{name, email}]
    #[command(after_help = AFTER_HELP)]
    Addresses,
    /// Print one JSON object a line for each Inbox thread as mail comes into it, until stopped
    ///
    /// For a program that reads a pipe. Each look asks iCloud for the Inbox threads with mail since the last
    /// one. It only reads: nothing is marked read and nothing is saved. A look that fails is said on stderr
    /// and tried again, more slowly; signed out, it stops (sign_in_required).
    ///
    /// Each line (JSONL, no envelope): {source: "mail", id (the thread's), at (Unix ms, its last message),
    /// from (the sender's name, or address), subject, text (its first words), unread}
    #[command(after_help = AFTER_HELP)]
    Watch(WatchArgs),
    /// Open iCloud Mail on the web in the browser, for a thread or a draft
    ///
    /// There is no window here: ID (a thread's or a draft's, as the lists print them) is checked for its
    /// shape only, then https://www.icloud.com/mail/ opens in the desktop's browser (xdg-open). An ID not
    /// written as one is refused (usage) and nothing opens.
    ///
    /// JSON: {id, url, opened: true}
    ///
    /// Examples:
    ///   icloud-mail open teyJmIjoiSU5CT1giLCJ0IjoiNDEifQ
    ///   icloud-mail open draft:77
    #[command(after_help = AFTER_HELP, verbatim_doc_comment)]
    Open {
        /// The thread or the draft, by the ID the lists print.
        #[arg(value_name = "ID")]
        id: String,
    },
}

#[derive(ClapArgs, Debug, Clone)]
pub struct ListArgs {
    /// Maximum number of threads (iCloud gives at most 200 a mailbox)
    #[arg(long, short = 'n', default_value_t = 25)]
    pub limit: u32,
    /// Only threads with mail before this time (Unix ms; use meta.next_before, or a last_at, to page)
    #[arg(long)]
    pub before: Option<i64>,
    /// Only threads with mail after this time (Unix ms)
    #[arg(long)]
    pub since: Option<i64>,
    /// Only unread threads
    #[arg(long)]
    pub unread: bool,
}

#[derive(Subcommand)]
pub enum ThreadsCommand {
    /// List threads in a mailbox
    ///
    /// JSON and flags as inbox.
    ///
    /// Examples:
    ///   icloud-mail threads list --folder all --since 1790000000000
    #[command(after_help = AFTER_HELP, verbatim_doc_comment)]
    List {
        #[arg(long, short = 'f', value_enum, default_value_t = Folder::Inbox)]
        folder: Folder,
        #[command(flatten)]
        list: ListArgs,
    },
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Folder {
    Inbox,
    Archive,
    Sent,
    /// The Inbox, the Archive and Sent together
    All,
}

impl Folder {
    pub fn as_str(self) -> &'static str {
        match self {
            Folder::Inbox => "inbox",
            Folder::Archive => "archive",
            Folder::Sent => "sent",
            Folder::All => "all",
        }
    }
}

#[derive(ClapArgs, Debug)]
pub struct SearchArgs {
    /// Words to search for (all must match); optional when a refinement is given
    pub query: Vec<String>,
    /// Sender name or address
    #[arg(long, value_name = "WHO")]
    pub from: Option<String>,
    /// Recipient name or address
    #[arg(long, value_name = "WHO")]
    pub to: Option<String>,
    /// Words in the subject
    #[arg(long, value_name = "WORDS")]
    pub subject: Option<String>,
    /// A phrase that must appear (iCloud finds its words in any order)
    #[arg(long, value_name = "PHRASE")]
    pub exact: Option<String>,
    /// Words where at least one must appear
    #[arg(long, value_name = "WORDS")]
    pub any: Option<String>,
    /// Words that must not appear
    #[arg(long, value_name = "WORDS")]
    pub none: Option<String>,
    /// Date range: last_7_days, last_30_days, last_90_days, or a year (2025)
    #[arg(long, value_name = "RANGE", conflicts_with_all = ["since", "before"])]
    pub date: Option<String>,
    /// Only mail after this time (Unix ms)
    #[arg(long)]
    pub since: Option<i64>,
    /// Only mail before this time (Unix ms)
    #[arg(long)]
    pub before: Option<i64>,
    /// Only this mailbox (default: all three)
    #[arg(long = "in", value_enum, value_name = "FOLDER")]
    pub folder: Option<SearchFolder>,
    /// Only mail with an attached file of this kind
    #[arg(long, value_enum, value_name = "KIND")]
    pub attachment: Option<AttachmentKind>,
    /// Maximum number of threads
    #[arg(long, short = 'n', default_value_t = 25)]
    pub limit: u32,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchFolder {
    Inbox,
    Archive,
    Sent,
}

impl SearchFolder {
    pub fn as_str(self) -> &'static str {
        match self {
            SearchFolder::Inbox => "inbox",
            SearchFolder::Archive => "archive",
            SearchFolder::Sent => "sent",
        }
    }
}

/// Kinds of attached file.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
#[value(rename_all = "snake_case")]
pub enum AttachmentKind {
    Any,
    Images,
    Pdfs,
    CalendarInvites,
    Documents,
    Spreadsheets,
    Presentations,
    Media,
    ZipFiles,
}

impl AttachmentKind {
    pub fn kind(self) -> search::AttachmentKind {
        use search::AttachmentKind as K;
        match self {
            Self::Any => K::Any,
            Self::Images => K::Images,
            Self::Pdfs => K::Pdfs,
            Self::CalendarInvites => K::CalendarInvites,
            Self::Documents => K::Documents,
            Self::Spreadsheets => K::Spreadsheets,
            Self::Presentations => K::Presentations,
            Self::Media => K::Media,
            Self::ZipFiles => K::ZipFiles,
        }
    }
}

#[derive(Subcommand)]
pub enum ThreadCommand {
    /// Show every message in a thread (does not mark it read unless --mark-read)
    ///
    /// A reply written and not yet sent is a draft, not a message of the thread.
    ///
    /// JSON: {thread: {id, subject, folder, snippet, from, to_address (the address of yours it came to),
    /// message_count, unread, has_attachments, last_at}, messages: [{id, thread_id, outgoing, from: {name,
    /// email}, to: [..], cc: [..], reply_to: [..], subject, date (Unix ms), text, has_html, message_id,
    /// attachments: [{id, filename, mime_type, size, inline}]}]}; with --html each message has html in
    /// place of has_html.
    ///
    /// Examples:
    ///   icloud-mail thread read teyJmIjoiSU5CT1giLCJ0IjoiNDEifQ
    #[command(after_help = AFTER_HELP, verbatim_doc_comment)]
    Read {
        /// Thread ID (t…)
        id: String,
        /// Output the original HTML bodies as well as the text
        #[arg(long)]
        html: bool,
        /// Also mark the thread as read
        #[arg(long)]
        mark_read: bool,
    },
    /// Move threads to the Archive
    ///
    /// The thread's ID changes with its mailbox: list the Archive for the new one.
    /// JSON: {done: [id], failed: [{id, error: {code, message}}]}
    #[command(after_help = AFTER_HELP)]
    Archive {
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
    },
    /// Move threads back to the Inbox
    ///
    /// JSON: {done: [id], failed: [{id, error: {code, message}}]}
    #[command(after_help = AFTER_HELP)]
    Unarchive {
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
    },
    /// Mark threads as unread
    ///
    /// JSON: {done: [id], failed: [{id, error: {code, message}}]}
    #[command(after_help = AFTER_HELP)]
    Unread {
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
    },
    /// Mark threads as read
    ///
    /// JSON: {done: [id], failed: [{id, error: {code, message}}]}
    #[command(after_help = AFTER_HELP)]
    Markread {
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
    },
    /// Move threads to iCloud Mail's Trash, which empties itself after 30 days
    ///
    /// Nothing asks first: the Trash is the way back.
    /// JSON: {done: [id], failed: [{id, error: {code, message}}]}
    #[command(after_help = AFTER_HELP)]
    Delete {
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
        /// Accepted and not needed: nothing asks
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(ClapArgs, Debug, Clone, Default)]
pub struct BodyArgs {
    /// Message body (plain text); use - to read it from stdin
    #[arg(long, short = 'm')]
    pub message: Option<String>,
    /// Read the message body from a file (- for stdin)
    #[arg(long, conflicts_with = "message")]
    pub message_file: Option<PathBuf>,
}

#[derive(ClapArgs, Debug)]
pub struct ComposeArgs {
    /// Recipient(s); repeat or comma-separate. "Name <a@example.org>" works
    #[arg(long, required = true, num_args = 1..)]
    pub to: Vec<String>,
    #[arg(long, num_args = 1..)]
    pub cc: Vec<String>,
    #[arg(long, num_args = 1..)]
    pub bcc: Vec<String>,
    /// One of your addresses (see `icloud-mail addresses`); defaults to the first
    #[arg(long)]
    pub from: Option<String>,
    #[arg(long, short = 's', required = true)]
    pub subject: String,
    #[command(flatten)]
    pub body: BodyArgs,
    /// Attach a file; repeat for more (the type is guessed from the extension; 14 MB in all)
    #[arg(long, value_name = "FILE")]
    pub attach: Vec<PathBuf>,
    /// Show the request that would be sent, without sending
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(ClapArgs, Debug)]
pub struct ReplyArgs {
    /// Thread ID (t…)
    pub thread_id: String,
    /// Reply to everyone on the latest message (your own addresses are left out)
    #[arg(long, short = 'a')]
    pub all: bool,
    /// Send from this address of yours instead of the one the thread was addressed to
    #[arg(long)]
    pub from: Option<String>,
    #[command(flatten)]
    pub body: BodyArgs,
    /// Don't quote the original message
    #[arg(long)]
    pub no_quote: bool,
    /// Attach a file; repeat for more (the type is guessed from the extension; 14 MB in all)
    #[arg(long, value_name = "FILE")]
    pub attach: Vec<PathBuf>,
    /// Show the request that would be sent, without sending
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Subcommand)]
pub enum DraftCommand {
    /// Save a new message, or a reply (--reply-to), as a draft; nothing is sent
    ///
    /// JSON: the draft: {id, from, to: [{name, email}], cc, bcc, subject, text, thread_id (the thread a
    /// reply answers) | null, attachments: [{id, filename, mime_type, size, inline}], updated_at (Unix ms)}.
    /// A file just attached has an empty id here: `draft show` gives the one to save it by.
    ///
    /// Examples:
    ///   icloud-mail draft create --to ann@example.com --subject "Ferry" -m "Two for the 9:10."
    ///   icloud-mail draft create --reply-to teyJmIjoiSU5CT1giLCJ0IjoiNDEifQ -m "Friday it is."
    #[command(after_help = AFTER_HELP, verbatim_doc_comment)]
    Create(DraftCreateArgs),
    /// List the drafts in iCloud Mail's Drafts mailbox, newest first (the newest 50 conversations)
    ///
    /// JSON: [the draft as create gives it, with snippet (its first words, where iCloud lists them) in
    /// place of text]
    #[command(after_help = AFTER_HELP)]
    List,
    /// Show a draft whole: who it is to, its text and its files
    ///
    /// JSON: the draft, as create gives it.
    #[command(after_help = AFTER_HELP)]
    Show {
        /// Draft ID (draft:…, see `icloud-mail draft list`)
        id: String,
    },
    /// Change a draft: only what you name changes
    ///
    /// iCloud saves a changed draft as a new message in the old one's place, so its ID changes: the new one
    /// is printed (and the summary names the old). A draft with a picture shown in its text is refused
    /// (usage): change it in iCloud Mail.
    ///
    /// JSON: the draft as it now stands, as create gives it.
    #[command(after_help = AFTER_HELP)]
    Edit(DraftEditArgs),
    /// Send a draft as it stands, at once; it is then no longer a draft
    ///
    /// Only when the person asked for it to be sent. A draft with no recipient is refused (usage).
    ///
    /// JSON: {thread_id: the thread a reply went into | null}
    #[command(after_help = AFTER_HELP)]
    Send {
        /// Draft ID (see `icloud-mail draft list`)
        id: String,
    },
    /// Delete drafts: to iCloud Mail's Trash
    ///
    /// Asks first at a terminal; elsewhere --yes is needed. iCloud moves a conversation's drafts together,
    /// so one of two drafts answering the same thread is refused (usage) rather than take the other along.
    ///
    /// JSON: {done: [id], failed: [{id, error: {code, message}}]}
    #[command(after_help = AFTER_HELP)]
    Delete {
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
        /// Delete without asking (required when nobody can be asked)
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(ClapArgs, Debug)]
pub struct DraftCreateArgs {
    /// Recipient(s); repeat or comma-separate. A draft needs none until it is sent
    #[arg(long, num_args = 1..)]
    pub to: Vec<String>,
    #[arg(long, num_args = 1..)]
    pub cc: Vec<String>,
    #[arg(long, num_args = 1..)]
    pub bcc: Vec<String>,
    /// One of your addresses (see `icloud-mail addresses`); defaults to the first
    #[arg(long)]
    pub from: Option<String>,
    #[arg(long, short = 's')]
    pub subject: Option<String>,
    #[command(flatten)]
    pub body: BodyArgs,
    /// Attach a file; repeat for more (the type is guessed from the extension; 14 MB in all)
    #[arg(long, value_name = "FILE")]
    pub attach: Vec<PathBuf>,
    /// Draft a reply to this thread's latest incoming message: addressed, quoted and threaded as `reply` does
    #[arg(long, value_name = "THREAD_ID")]
    pub reply_to: Option<String>,
    /// With --reply-to: reply to everyone on the latest message
    #[arg(long, short = 'a', requires = "reply_to")]
    pub all: bool,
    /// With --reply-to: don't quote the original message
    #[arg(long, requires = "reply_to")]
    pub no_quote: bool,
}

#[derive(ClapArgs, Debug)]
pub struct DraftEditArgs {
    /// Draft ID (see `icloud-mail draft list`)
    pub id: String,
    /// Replace the recipients; --to "" clears them
    #[arg(long, num_args = 1..)]
    pub to: Option<Vec<String>>,
    /// Replace the Cc recipients; --cc "" clears them
    #[arg(long, num_args = 1..)]
    pub cc: Option<Vec<String>>,
    /// Replace the Bcc recipients; --bcc "" clears them
    #[arg(long, num_args = 1..)]
    pub bcc: Option<Vec<String>>,
    /// Send it from another of your addresses
    #[arg(long)]
    pub from: Option<String>,
    #[arg(long, short = 's')]
    pub subject: Option<String>,
    /// Replace the text (the whole of it, a reply's quote included)
    #[command(flatten)]
    pub body: BodyArgs,
    /// Add a file; repeat for more
    #[arg(long, value_name = "FILE")]
    pub attach: Vec<PathBuf>,
    /// Remove a file by its name; repeat for more
    #[arg(long, value_name = "NAME")]
    pub detach: Vec<String>,
}

#[derive(Subcommand)]
pub enum AttachmentCommand {
    /// List the attachments in a thread
    ///
    /// JSON: [{message_id, attachment: {id, filename, mime_type, size, inline}}]
    #[command(after_help = AFTER_HELP)]
    List {
        /// Thread ID (t…)
        thread_id: String,
    },
    /// Download an attachment (a message's, or a draft's)
    ///
    /// A name the sender chose never replaces a file already there (it becomes "name (1).pdf"); a path
    /// given with -o does. JSON: {id, path, size, content_type}; with -o - the bytes alone, on stdout.
    ///
    /// Examples:
    ///   icloud-mail attachment save <attachment-id> -o ~/Downloads/
    #[command(after_help = AFTER_HELP, verbatim_doc_comment)]
    Save {
        /// Attachment ID (a…, from `thread read`, `attachment list` or `draft show`)
        id: String,
        /// Output file or directory (- for stdout); defaults to the attachment's name in the current directory
        #[arg(long, short = 'o')]
        output: Option<PathBuf>,
    },
}

#[derive(ClapArgs, Debug)]
pub struct RawArgs {
    /// Message ID (t…/m…, from `thread read`)
    pub id: String,
    /// Write to a file instead of stdout
    #[arg(long, short = 'o')]
    pub output: Option<PathBuf>,
}

#[derive(ClapArgs, Debug)]
pub struct WatchArgs {
    /// Also print the threads with mail since this time, in Unix milliseconds.
    #[arg(long, value_name = "UNIX_MS")]
    pub since: Option<i64>,
    /// Seconds between looks.
    #[arg(long, default_value_t = 30, value_name = "SECONDS")]
    pub interval: u64,
    /// Stop after this many looks (for scripts and tests).
    #[arg(long, value_name = "N")]
    pub max_polls: Option<u64>,
}

/// What a command runs with.
pub struct Ctx {
    pub mode: Mode,
    pub mail: Mail,
}

pub type Outcome = Result<Response, CliError>;

pub(crate) fn usage(msg: impl Into<String>) -> CliError {
    icloud_app::cli::usage(msg)
}

pub(crate) fn other(msg: impl Into<String>) -> CliError {
    icloud_app::cli::other(msg)
}

pub(crate) fn not_found(msg: impl Into<String>) -> CliError {
    CliError::new("not_found", EXIT_ERROR, msg)
}

/// An iCloud Mail failure as the contract's code, message and hint: icloud-session's failures as every
/// iCloud tool reports them.
pub(crate) fn failure(e: Error) -> CliError {
    match e {
        // There is no app with a Sign In button here: the shared hint as it is.
        Error::Session(e) => output::session_failure(&e),
        Error::NotFound(m) => not_found(m),
        Error::Usage(m) => usage(m),
        Error::Unexpected(m) => CliError::new("bad_response", EXIT_ERROR, m).hint(output::SERVICE_TROUBLE_HINT),
        Error::Refused { status, message } => output::http_failure(status, message),
        Error::Unavailable(m) => other(m),
    }
}

/// Runs the command line on the process arguments and returns the exit code.
pub fn run() -> u8 {
    let args = match output::parse::<Args>() {
        Ok(args) => args,
        Err(code) => return code,
    };
    let mode = args.out.mode();
    let ctx = Ctx {
        mode,
        mail: Mail::new(),
    };
    match dispatch(&ctx, args.command) {
        Ok(resp) => resp.print(mode),
        Err(e) => e.report(mode),
    }
}

fn dispatch(ctx: &Ctx, command: Command) -> Outcome {
    match command {
        Command::Inbox(a) => mail::list(ctx, Folder::Inbox, &a),
        Command::Archive(a) => mail::list(ctx, Folder::Archive, &a),
        Command::Sent(a) => mail::list(ctx, Folder::Sent, &a),
        Command::Threads(ThreadsCommand::List { folder, list }) => mail::list(ctx, folder, &list),
        Command::Search(a) => mail::search(ctx, &a),
        Command::Thread(t) => mail::thread(ctx, t),
        Command::Compose(a) => mail::compose(ctx, &a),
        Command::Reply(a) => mail::reply(ctx, &a),
        Command::Draft(d) => drafts::draft(ctx, d),
        Command::Attachment(a) => mail::attachment(ctx, a),
        Command::Raw(a) => mail::raw(ctx, &a),
        Command::Addresses => mail::own_addresses(ctx),
        Command::Watch(a) => mail::watch(ctx, &a),
        Command::Open { id } => mail::open(&id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arguments_are_consistent() {
        use clap::CommandFactory;
        Args::command().debug_assert();
    }

    #[test]
    fn each_failure_has_its_code() {
        let code = |e: Error| failure(e).code;
        assert_eq!(
            code(Error::Session(icloud_session::Error::Offline("x".into()))),
            "offline"
        );
        assert_eq!(code(Error::NotFound("x".into())), "not_found");
        assert_eq!(code(Error::Usage("x".into())), "usage");
        assert_eq!(code(Error::Unexpected("x".into())), "bad_response");
        assert_eq!(code(Error::Unavailable("x".into())), "error");
        let refused = |status| Error::Refused {
            status,
            message: "x".into(),
        };
        assert_eq!(code(refused(400)), "http");
        assert_eq!(code(refused(421)), "session_rejected");
        assert!(failure(refused(503)).hint.is_some());
    }
}
