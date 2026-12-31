//! `icloud mail`: iCloud Mail (`mail/`).

use crate::schema::Effect::{Delete, Read, Send, Write};
use crate::schema::{App, Record};

const BATCH: &str = "{done: [id], failed: [{id, error: {code, message}}]}";
const SENT: &str = "{thread_id: the thread a reply went into | null}; with --dry-run {dry_run: true, request: {from?, to, cc, bcc, subject, text, reply_to_message_id?, attachments?: [{filename, mime_type, size}]}}";
const PAGE: &str = "{next_page_token?}";

pub const APP: App = App {
    name: "mail",
    base: &["error"],
    records: &[
        Record::new("mail.list", Read)
            .data("[{id, subject, folder, snippet, from: {name, email} | null, to_address: null, message_count, unread, has_attachments, last_at (Unix ms)}]")
            .meta("{mailbox, next_page_token?}"),
        Record::new("mail.edit", Write).data(BATCH).errors(&["not_found"]),
        Record::new("mail.delete", Delete).data(BATCH).errors(&["not_found", "cancelled"]),
        Record::new("mail.send", Send)
            .data(SENT)
            .errors(&["io", "cancelled", "not_found"])
            .native(),
        Record::new("mail.reply", Send)
            .data(SENT)
            .errors(&["io", "cancelled", "not_found"])
            .native(),
        Record::new("mail.forward", Send)
            .data(SENT)
            .errors(&["io", "cancelled", "not_found"])
            .native(),
        Record::new("mail.export", Read)
            .data("with -o FILE {id, path, size}; otherwise the message's bytes on stdout, no envelope")
            .errors(&["io", "not_found"]),
        Record::new("mail.sync", Write)
            .data("{dir, mailboxes: [\"inbox\"|\"archive\"|\"sent\"], threads, written, removed}; --count prints threads")
            .errors(&["io"]),
        Record::new("mail.watch", Read)
            .data("no envelope: one JSON object a line, {source: \"mail\", id (the thread's), at (Unix ms, its last message), from (the sender's name, or address), subject, text (its first words), unread}; when an Inbox thread leaves Inbox (deleted or moved, omitted with --exit-on-first), {source: \"mail\", change: \"deleted\", id, at}"),
        Record::new("mail.open", Read)
            .local()
            .data("nothing: the Mail window opens (at the thread or the draft), in this command's place; without the icloud-mail package, {id | null, url, opened: true} once iCloud Mail on the web is open in the browser"),
        Record::new("mail.attachment.list", Read)
            .data("[{message_id, attachment: {id, filename, mime_type, size, inline}}]")
            .meta(PAGE)
            .errors(&["not_found"]),
        Record::new("mail.attachment.export", Read)
            .data("{id, path, size, content_type}; with -o - the bytes alone on stdout, no envelope")
            .errors(&["io", "not_found"]),
        Record::new("mail.address.list", Read).data("[{name, email}]").meta(PAGE),
    ],
};
