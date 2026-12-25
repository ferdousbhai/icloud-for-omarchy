//! The command line: the arguments, and each command's run, as `icloud mail` (the one `icloud` command mounts
//! [`Cli`] and calls [`run`]). From cloudmail v0.9.0 `crates/cloudmail/src/cli.rs` and `main.rs`; the commands
//! themselves are in [`crate::mail`] and [`crate::drafts`].
//!
//! Output follows the shared product contract ([`icloud_session::output`]): text on a terminal, the JSON
//! envelope when piped, `--json`/`--styled`/`--quiet`/`--ids-only`/`--count` to choose. A failure in a machine
//! mode is `{"ok":false,"error":{"code","message","hint"?}}` on one line of stderr; stdout holds only results.
//! Exit codes are 0 and 1: the error's `code` says what failed. The grammar (verbs, paging, `--dry-run`,
//! `--yes`) is docs/CLI.md's; each command's output shape is its record in `cli/src/records/mail.rs`.

use std::path::PathBuf;

use clap::{Args as ClapArgs, Subcommand, ValueEnum};
use icloud_app::page::Paging;
use icloud_session::cli::EXIT_ERROR;
use icloud_session::output::{self, CliError, Mode, Response};

use crate::error::Error;
use crate::service::Mail;
use crate::{drafts, mail, mirror, search};

const AFTER_HELP: &str = "\
IDs: a thread is t…, a message t…/m… (in `icloud mail show`), an attachment
a…, a draft draft:<number>. They are what the commands print; a changed
draft gets a new ID, which `icloud mail draft edit` prints. `icloud open
mail:<id>` opens any of them.

Sending: send, reply and draft send ask first at a terminal and need --yes
anywhere else, as a delete does. Write a draft (icloud mail draft add)
unless the person asked for the message to be sent.

Read and write commands ask iCloud directly; `icloud mail sync` writes a
one-way read-only Markdown mirror (default ~/Mail/iCloud). A file being
attached passes through a private temporary file, removed at once.";

/// `icloud mail`: iCloud Mail.
#[derive(ClapArgs)]
#[command(
    about = "iCloud Mail: read, search, reply, draft and send",
    long_about = "iCloud Mail: read, search, reply, draft and send. A thread is the main thing; drafts, attachments and your addresses are nouns of their own.",
    after_help = AFTER_HELP
)]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List threads in a mailbox, newest first
    ///
    /// Examples:
    ///   icloud mail list
    ///   icloud mail list --mailbox archive --unread --limit 10
    #[command(verbatim_doc_comment)]
    List(ListArgs),
    /// Search the Inbox, the Archive and Sent, by words and refinements
    ///
    /// iCloud Mail finds one text in one field a request, so each of the words, --from, --to, --subject and
    /// --exact is a request and a thread must be found by all; --any is a request a word; --none leaves out
    /// what its words find. --from finds whole names and addresses, not parts of one, and the words of
    /// --exact are found in any order (the summary and meta.notes say so).
    ///
    /// Examples:
    ///   icloud mail search ferry tickets
    ///   icloud mail search --from ann@example.com --date last_30_days
    ///   icloud mail search invoice --attachment pdfs --in archive
    #[command(verbatim_doc_comment)]
    Search(SearchArgs),
    /// Show every message in a thread (nothing is marked read: `icloud mail edit ID --read` does)
    ///
    /// A reply written and not yet sent is a draft, not a message of the thread.
    ///
    /// Examples:
    ///   icloud mail show teyJmIjoiSU5CT1giLCJ0IjoiNDEifQ
    #[command(verbatim_doc_comment)]
    Show {
        /// Thread ID (t…)
        id: String,
        /// Output the original HTML bodies as well as the text
        #[arg(long)]
        html: bool,
    },
    /// Mark threads read or unread, or move them to the Archive or back to the Inbox
    ///
    /// A thread's ID changes with its mailbox: list the mailbox for the new one.
    ///
    /// Examples:
    ///   icloud mail edit teyJmIjoiSU5CT1giLCJ0IjoiNDEifQ --read
    ///   icloud mail edit teyJmIjoiSU5CT1giLCJ0IjoiNDEifQ --mailbox archive
    #[command(verbatim_doc_comment)]
    Edit(EditArgs),
    /// Move threads to iCloud Mail's Trash, which empties itself after 30 days
    Delete {
        /// Thread IDs (t…)
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
        /// Delete without asking (required where nobody can be asked)
        #[arg(long, short = 'y')]
        yes: bool,
        /// Say what would be deleted, and delete nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Write and send a new message (or send a Markdown draft file with --draft-file)
    ///
    /// The text comes from -m, --message-file, or stdin when it is piped; at a terminal with none of them
    /// $VISUAL or $EDITOR opens. With --draft-file, recipients, subject, optional reply_to/attachments and body
    /// are read from a Markdown file with YAML frontmatter (and the file is deleted after a confirmed send unless
    /// --keep is passed). It asks first at a terminal, and needs --yes anywhere else: use `icloud mail draft add`
    /// unless the person asked for it to be sent, and --dry-run to see what would go.
    ///
    /// Examples:
    ///   icloud mail send --to ann@example.com --subject "Ferry" -m "Two for the 9:10." --dry-run
    ///   icloud mail send --to ann@example.com --subject "Plan" --message-file plan.txt --attach plan.pdf --yes
    ///   icloud mail send --draft-file ~/Mail/iCloud/Drafts/ferry.md --dry-run
    #[command(verbatim_doc_comment)]
    Send(ComposeArgs),
    /// Reply to the latest incoming message in a thread
    ///
    /// Addressed to who wrote it (its Reply-To when it has one), from the address of yours it came to, with
    /// the message quoted below your text and the reply headers that keep it in the conversation. It asks
    /// first at a terminal, and needs --yes anywhere else: use `icloud mail draft add --reply-to` unless the
    /// person asked for it to be sent.
    ///
    /// Examples:
    ///   icloud mail reply teyJmIjoiSU5CT1giLCJ0IjoiNDEifQ -m "Friday it is." --dry-run
    #[command(verbatim_doc_comment)]
    Reply(ReplyArgs),
    /// Forward a thread's latest message, with its attachments
    ///
    /// To whom --to names, with "Fwd:" before the subject, your text (if any) above the forwarded message's
    /// headers and text, and its attachments sent again (--no-attachments leaves them out). It asks first at a
    /// terminal, and needs --yes anywhere else: use `icloud mail draft add --forward` unless the person asked
    /// for it to be sent.
    ///
    /// Examples:
    ///   icloud mail forward teyJmIjoiSU5CT1giLCJ0IjoiNDEifQ --to sam@example.com -m "See below." --dry-run
    #[command(verbatim_doc_comment)]
    Forward(ForwardArgs),
    /// Download a message as it was sent (.eml)
    ///
    /// To stdout when it is piped, or to -o FILE.
    ///
    /// Examples:
    ///   icloud mail export <message-id> -o message.eml
    #[command(verbatim_doc_comment)]
    Export(RawArgs),
    /// Mirror threads as read-only Markdown files in a local folder (default ~/Mail/iCloud)
    ///
    /// One-way mirror: writes `<dir>/<mailbox>/<YYYY-MM-DD>-<slug>-<tid>.md` with YAML frontmatter and
    /// plain-text bodies, creates `<dir>/Drafts/` for outgoing Markdown drafts, writes `<dir>/_status.json`,
    /// and prunes stale thread files in synced mailbox folders without touching `Drafts/`. With --follow,
    /// keeps the mirror updated as mail arrives or leaves the Inbox.
    ///
    /// Examples:
    ///   icloud mail sync
    ///   icloud mail sync --mailbox inbox --limit 50
    ///   icloud mail sync --dir ~/Mail/iCloud --follow
    #[command(verbatim_doc_comment)]
    Sync(SyncArgs),
    /// Print one JSON object a line for each Inbox thread as mail comes into it, until stopped
    ///
    /// For a program that reads a pipe. It looks when iCloud's push says Mail changed (every --interval when
    /// push is not available, which it says once on stderr); each look asks iCloud for the Inbox threads with mail
    /// since the last one. It only reads: nothing is marked read and nothing is saved. A look that fails is said on stderr
    /// and tried again, more slowly; signed out, it stops (sign_in_required). The lines are not an envelope.
    /// Use --thread, --exit-on-first and --timeout to wait for a single reply with a bounded lifetime.
    Watch(WatchArgs),
    /// Open the Mail window, at a thread or a draft
    ///
    /// With no ID, the window opens on the Inbox; with one (a thread's or a draft's, as the lists print
    /// them), on that thread, in its mailbox, or that draft, to write. The window is the icloud-mail
    /// package: in the window already open when there is one, in this command's place otherwise. Without
    /// it, https://www.icloud.com/mail/ opens in the desktop's browser (xdg-open). An ID not written as
    /// one is refused (usage) and nothing opens.
    ///
    /// Examples:
    ///   icloud mail open
    ///   icloud mail open teyJmIjoiSU5CT1giLCJ0IjoiNDEifQ
    ///   icloud mail open draft:77
    #[command(verbatim_doc_comment)]
    Open {
        /// The thread or the draft, by the ID the lists print.
        #[arg(value_name = "ID")]
        id: Option<String>,
    },
    /// Messages written and not sent: list, show, add, edit, delete and send drafts
    #[command(subcommand)]
    Draft(DraftCommand),
    /// The files attached to mail: list and export them
    #[command(subcommand)]
    Attachment(AttachmentCommand),
    /// The addresses the account sends from
    #[command(subcommand)]
    Address(AddressCommand),
}

#[derive(ClapArgs, Debug, Clone)]
pub struct ListArgs {
    /// Which mailbox: the Inbox, the Archive, Sent, or the three together
    #[arg(long, short = 'f', value_enum, default_value_t = Folder::Inbox)]
    pub mailbox: Folder,
    /// Maximum number of threads a page
    #[arg(long, short = 'n', default_value_t = 20)]
    pub limit: u32,
    /// Only threads with mail before this time (Unix ms)
    #[arg(long)]
    pub before: Option<i64>,
    /// Only threads with mail after this time (Unix ms)
    #[arg(long)]
    pub since: Option<i64>,
    /// Only unread threads
    #[arg(long)]
    pub unread: bool,
    #[command(flatten)]
    pub paging: Paging,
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

/// Where `edit --mailbox` moves a thread.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveTo {
    Inbox,
    Archive,
}

#[derive(ClapArgs, Debug)]
pub struct EditArgs {
    /// Thread IDs (t…)
    #[arg(required = true, num_args = 1..)]
    pub ids: Vec<String>,
    /// Mark them read
    #[arg(long, conflicts_with = "unread")]
    pub read: bool,
    /// Mark them unread
    #[arg(long)]
    pub unread: bool,
    /// Move them to this mailbox
    #[arg(long, value_enum)]
    pub mailbox: Option<MoveTo>,
    /// Say what would change, and change nothing
    #[arg(long)]
    pub dry_run: bool,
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
    /// Maximum number of threads a page
    #[arg(long, short = 'n', default_value_t = 20)]
    pub limit: u32,
    #[command(flatten)]
    pub paging: Paging,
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

#[derive(ClapArgs, Debug, Clone, Default)]
pub struct BodyArgs {
    /// Message body (plain text); use - to read it from stdin
    #[arg(long, short = 'm', alias = "body")]
    pub message: Option<String>,
    /// Read the message body from a file (- for stdin)
    #[arg(long, conflicts_with = "message")]
    pub message_file: Option<PathBuf>,
}

#[derive(ClapArgs, Debug)]
pub struct ComposeArgs {
    /// Recipient(s); repeat or comma-separate. "Name <a@example.org>" works
    #[arg(long, required_unless_present = "draft_file", num_args = 1..)]
    pub to: Vec<String>,
    /// Cc recipient(s); repeat or comma-separate
    #[arg(long, num_args = 1..)]
    pub cc: Vec<String>,
    /// Bcc recipient(s); repeat or comma-separate
    #[arg(long, num_args = 1..)]
    pub bcc: Vec<String>,
    /// One of your addresses (see `icloud mail address list`); defaults to the first
    #[arg(long)]
    pub from: Option<String>,
    /// The subject line
    #[arg(long, short = 's', required_unless_present = "draft_file")]
    pub subject: Option<String>,
    #[command(flatten)]
    pub body: BodyArgs,
    /// Attach a file; repeat for more (the type is guessed from the extension; 14 MB in all)
    #[arg(long, value_name = "FILE")]
    pub attach: Vec<PathBuf>,
    /// Read recipients, subject, optional reply_to/attachments and body from a Markdown draft file with YAML frontmatter
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with_all = ["to", "cc", "bcc", "from", "subject", "message", "message_file", "attach"]
    )]
    pub draft_file: Option<PathBuf>,
    /// With --draft-file: keep the draft file on disk after sending instead of deleting it
    #[arg(long, requires = "draft_file")]
    pub keep: bool,
    /// Show the request that would be sent, without sending
    #[arg(long)]
    pub dry_run: bool,
    /// Send without asking (required where nobody can be asked)
    #[arg(long, short = 'y')]
    pub yes: bool,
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
    /// Send without asking (required where nobody can be asked)
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(ClapArgs, Debug)]
pub struct ForwardArgs {
    /// Thread ID (t…): its latest message is forwarded
    pub thread_id: String,
    /// Recipient(s); repeat or comma-separate. "Name <a@example.org>" works
    #[arg(long, required = true, num_args = 1..)]
    pub to: Vec<String>,
    /// Cc recipient(s); repeat or comma-separate
    #[arg(long, num_args = 1..)]
    pub cc: Vec<String>,
    /// Bcc recipient(s); repeat or comma-separate
    #[arg(long, num_args = 1..)]
    pub bcc: Vec<String>,
    /// One of your addresses (see `icloud mail address list`); defaults to the first
    #[arg(long)]
    pub from: Option<String>,
    #[command(flatten)]
    pub body: BodyArgs,
    /// Leave the forwarded message's attachments out
    #[arg(long)]
    pub no_attachments: bool,
    /// Attach a file besides; repeat for more (14 MB in all, the forwarded ones included)
    #[arg(long, value_name = "FILE")]
    pub attach: Vec<PathBuf>,
    /// Show the request that would be sent, without sending
    #[arg(long)]
    pub dry_run: bool,
    /// Send without asking (required where nobody can be asked)
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Subcommand)]
pub enum DraftCommand {
    /// List the drafts in iCloud Mail's Drafts mailbox, newest first
    List {
        /// Maximum number of drafts a page
        #[arg(long, short = 'n', default_value_t = 20)]
        limit: usize,
        #[command(flatten)]
        paging: Paging,
    },
    /// Show a draft whole: who it is to, its text and its files
    Show {
        /// Draft ID (draft:…, see `icloud mail draft list`)
        id: String,
    },
    /// Save a new message, or a reply (--reply-to), as a draft; nothing is sent
    ///
    /// A file just attached has an empty id in what this prints: `icloud mail draft show` gives the one to
    /// export it by.
    ///
    /// Examples:
    ///   icloud mail draft add --to ann@example.com --subject "Ferry" -m "Two for the 9:10."
    ///   icloud mail draft add --reply-to teyJmIjoiSU5CT1giLCJ0IjoiNDEifQ -m "Friday it is."
    #[command(verbatim_doc_comment)]
    Add(DraftCreateArgs),
    /// Change a draft: only what you name changes
    ///
    /// iCloud saves a changed draft as a new message in the old one's place, so its ID changes: the new one
    /// is printed (and the summary names the old). A draft with a picture shown in its text is refused
    /// (usage): change it in iCloud Mail.
    Edit(DraftEditArgs),
    /// Delete drafts: to iCloud Mail's Trash
    ///
    /// Asks first at a terminal; elsewhere --yes is needed. iCloud moves a conversation's drafts together,
    /// so one of two drafts answering the same thread is refused (usage) rather than take the other along.
    Delete {
        /// Draft IDs (draft:…)
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
        /// Delete without asking (required where nobody can be asked)
        #[arg(long, short = 'y')]
        yes: bool,
        /// Say what would be deleted, and delete nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Send a draft as it stands; it is then no longer a draft
    ///
    /// Only when the person asked for it to be sent: it asks first at a terminal and needs --yes anywhere
    /// else. A draft with no recipient is refused (usage). --dry-run shows the draft that would go.
    Send {
        /// Draft ID (see `icloud mail draft list`)
        id: String,
        /// Send without asking (required where nobody can be asked)
        #[arg(long, short = 'y')]
        yes: bool,
        /// Show the draft that would be sent, without sending
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(ClapArgs, Debug)]
pub struct DraftCreateArgs {
    /// Recipient(s); repeat or comma-separate. A draft needs none until it is sent
    #[arg(long, num_args = 1..)]
    pub to: Vec<String>,
    /// Cc recipient(s); repeat or comma-separate
    #[arg(long, num_args = 1..)]
    pub cc: Vec<String>,
    /// Bcc recipient(s); repeat or comma-separate
    #[arg(long, num_args = 1..)]
    pub bcc: Vec<String>,
    /// One of your addresses (see `icloud mail address list`); defaults to the first
    #[arg(long)]
    pub from: Option<String>,
    /// The subject line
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
    /// Draft a forward of this thread's latest message, with its attachments, as `forward` does
    #[arg(long, value_name = "THREAD_ID", conflicts_with = "reply_to")]
    pub forward: Option<String>,
    /// Say what would be saved, and save nothing
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(ClapArgs, Debug)]
pub struct DraftEditArgs {
    /// Draft ID (see `icloud mail draft list`)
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
    /// The subject line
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
    /// Say what would change, and change nothing
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Subcommand)]
pub enum AttachmentCommand {
    /// List the attachments in a thread
    List {
        /// Thread ID (t…)
        thread_id: String,
        /// Maximum number of attachments a page
        #[arg(long, short = 'n', default_value_t = 100)]
        limit: usize,
        #[command(flatten)]
        paging: Paging,
    },
    /// Download an attachment (a message's, or a draft's) to a file
    ///
    /// A name the sender chose never replaces a file already there (it becomes "name (1).pdf"); a path
    /// given with -o does. With -o - the bytes alone go to stdout.
    ///
    /// Examples:
    ///   icloud mail attachment export <attachment-id> -o ~/Downloads/
    #[command(verbatim_doc_comment)]
    Export {
        /// Attachment ID (a…, from `icloud mail show`, `attachment list` or `draft show`)
        id: String,
        /// Output file or directory (- for stdout); defaults to the attachment's name in the current directory
        #[arg(long, short = 'o')]
        output: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
pub enum AddressCommand {
    /// The addresses the account sends from, its usual one first
    List {
        /// Maximum number of addresses a page
        #[arg(long, short = 'n', default_value_t = 100)]
        limit: usize,
        #[command(flatten)]
        paging: Paging,
    },
}

#[derive(ClapArgs, Debug)]
pub struct RawArgs {
    /// Message ID (t…/m…, from `icloud mail show`)
    pub id: String,
    /// Write to a file instead of stdout
    #[arg(long, short = 'o')]
    pub output: Option<PathBuf>,
}

#[derive(ClapArgs, Debug)]
pub struct SyncArgs {
    /// Mirror directory (default ~/Mail/iCloud)
    #[arg(long, value_name = "PATH")]
    pub dir: Option<PathBuf>,
    /// Which mailbox to mirror: inbox, archive, sent, or all three
    #[arg(long, short = 'f', value_enum, default_value_t = Folder::All)]
    pub mailbox: Folder,
    /// Maximum number of threads per mailbox to mirror
    #[arg(long, short = 'n', default_value_t = 100)]
    pub limit: u32,
    /// Keep running after the initial sync and update mirrored threads as mail arrives
    #[arg(long)]
    pub follow: bool,
    /// Seconds between polls in --follow mode when push is unavailable
    #[arg(long, default_value_t = 30, value_name = "SECONDS")]
    pub interval: u64,
    /// Stop --follow after this many polls (for scripts and tests)
    #[arg(long, value_name = "N", requires = "follow")]
    pub max_polls: Option<u64>,
    /// Say what would be synced, and change nothing
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(ClapArgs, Debug)]
pub struct WatchArgs {
    /// Also print the threads with mail since this time, in Unix milliseconds.
    #[arg(long, value_name = "UNIX_MS")]
    pub since: Option<i64>,
    /// Only emit events for this thread ID (t…).
    #[arg(long, value_name = "ID")]
    pub thread: Option<String>,
    /// Exit 0 immediately after emitting the first matching incoming thread (ignores deletions).
    #[arg(long)]
    pub exit_on_first: bool,
    /// Stop cleanly after this duration (e.g. 90s, 30m, 2h, 1h30m).
    #[arg(long, value_name = "DURATION", value_parser = crate::watch::parse_duration)]
    pub timeout: Option<std::time::Duration>,
    /// Seconds between looks while iCloud's push is not available (with it, a look every 15 minutes besides).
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
        Error::Session(e) => icloud_app::cli::session_failure(&e),
        Error::NotFound(m) => not_found(m),
        Error::Usage(m) => usage(m),
        Error::Unexpected(m) => CliError::new("bad_response", EXIT_ERROR, m).hint(output::SERVICE_TROUBLE_HINT),
        Error::Refused { status, message } => output::http_failure(status, message),
        Error::Unavailable(m) => other(m),
    }
}

/// Runs `icloud mail` with what `icloud` parsed, in `mode`, and returns the exit code.
pub fn run(cli: Cli, mode: Mode) -> u8 {
    let ctx = Ctx {
        mode,
        mail: Mail::new(),
    };
    match dispatch(&ctx, cli.command) {
        Ok(resp) => resp.print(mode),
        Err(e) => e.report(mode),
    }
}

fn dispatch(ctx: &Ctx, command: Command) -> Outcome {
    match command {
        Command::List(a) => mail::list(ctx, &a),
        Command::Search(a) => mail::search(ctx, &a),
        Command::Show { id, html } => mail::show(ctx, &id, html),
        Command::Edit(a) => mail::edit_threads(ctx, &a),
        Command::Delete { ids, yes, dry_run: _ } => mail::delete_threads(ctx, &ids, yes),
        Command::Send(a) => mail::compose(ctx, &a),
        Command::Reply(a) => mail::reply(ctx, &a),
        Command::Forward(a) => mail::forward(ctx, &a),
        Command::Export(a) => mail::raw(ctx, &a),
        Command::Sync(a) => mirror::sync(ctx, &a),
        Command::Watch(a) => mail::watch(ctx, &a),
        Command::Open { id } => mail::open(id.as_deref()),
        Command::Draft(d) => drafts::draft(ctx, d),
        Command::Attachment(a) => mail::attachment(ctx, a),
        Command::Address(AddressCommand::List { limit, paging }) => mail::own_addresses(ctx, limit, &paging),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arguments_are_consistent() {
        use clap::Args as _;
        Cli::augment_args(clap::Command::new("mail")).debug_assert();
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

    #[test]
    fn watch_flags_parse_and_reject_bad_timeout() {
        use clap::{Args as _, FromArgMatches as _};
        let cmd = Cli::augment_args(clap::Command::new("mail"));
        let m = cmd
            .clone()
            .try_get_matches_from([
                "mail",
                "watch",
                "--thread",
                "t123",
                "--since",
                "42",
                "--exit-on-first",
                "--timeout",
                "2h",
            ])
            .unwrap();
        let cli = Cli::from_arg_matches(&m).unwrap();
        match cli.command {
            Command::Watch(a) => {
                assert_eq!(a.thread.as_deref(), Some("t123"));
                assert_eq!(a.since, Some(42));
                assert!(a.exit_on_first);
                assert_eq!(a.timeout, Some(std::time::Duration::from_secs(7200)));
            }
            _ => panic!("expected watch command"),
        }
        assert!(cmd.try_get_matches_from(["mail", "watch", "--timeout", "0s"]).is_err());
    }
}
