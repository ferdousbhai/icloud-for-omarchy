//! What the commands print: threads, messages, drafts and their files. From cloud-mail v0.9.0
//! `crates/cloudmail-api/src/types.rs`.

use serde::Serialize;

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq, Hash)]
pub struct Address {
    pub name: Option<String>,
    pub email: String,
}

impl Address {
    fn trimmed_name(&self) -> Option<&str> {
        self.name.as_deref().map(str::trim).filter(|n| !n.is_empty())
    }

    pub fn display(&self) -> String {
        self.trimmed_name().map_or_else(|| self.email.clone(), str::to_string)
    }

    /// "Name <email>" suitable for an address field.
    pub fn formatted(&self) -> String {
        self.trimmed_name()
            .map_or_else(|| self.email.clone(), |n| format!("{n} <{}>", self.email))
    }
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct ThreadSummary {
    pub id: String,
    pub subject: String,
    /// `inbox`, `archive` or `sent`; `drafts` for a draft shown as a row.
    pub folder: String,
    pub snippet: String,
    pub from: Option<Address>,
    /// The address of yours the thread came to, when a thread read whole says.
    pub to_address: Option<String>,
    pub message_count: i64,
    pub unread: bool,
    pub has_attachments: bool,
    /// When its last message came (Unix ms).
    pub last_at: i64,
}

impl ThreadSummary {
    pub fn sender(&self) -> Option<String> {
        self.from.as_ref().map(Address::display)
    }
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Attachment {
    pub id: String,
    pub filename: String,
    pub mime_type: String,
    pub size: i64,
    pub inline: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Message {
    pub id: String,
    pub thread_id: String,
    pub outgoing: bool,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub subject: String,
    pub date: i64,
    pub text: Option<String>,
    pub html: Option<String>,
    pub message_id: Option<String>,
    pub attachments: Vec<Attachment>,
}

impl Message {
    /// Who a reply goes to: the original recipients of your own message, else Reply-To, else From.
    pub fn reply_recipients(&self) -> &[Address] {
        if self.outgoing {
            &self.to
        } else if !self.reply_to.is_empty() {
            &self.reply_to
        } else {
            std::slice::from_ref(&self.from)
        }
    }

    /// The plain-text body, converted from the HTML when there is no text part.
    pub fn plain_text(&self) -> String {
        match (&self.text, &self.html) {
            (Some(t), _) if !t.trim().is_empty() => t.clone(),
            (_, Some(h)) => crate::text::html_to_text(h),
            _ => String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SendRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to_message_id: Option<String>,
    /// Shown by name, type and size in a preview (`--dry-run`), never whole.
    #[serde(skip)]
    pub attachments: Vec<OutgoingAttachment>,
}

/// A file sent with a message.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OutgoingAttachment {
    pub filename: String,
    pub mime_type: String,
    pub content: Vec<u8>,
}

/// A message written and not yet sent: a message of iCloud Mail's Drafts mailbox, which its
/// other apps show too.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Draft {
    pub id: String,
    /// The address it is from ("Name <address>" or an address); empty for the account's usual one.
    pub from: String,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub text: String,
    /// The thread it answers, for a reply's draft.
    pub thread_id: Option<String>,
    pub attachments: Vec<Attachment>,
    /// When it was last saved (Unix ms); 0 when iCloud doesn't say.
    pub updated_at: i64,
}

impl Draft {
    pub fn recipients(&self) -> impl Iterator<Item = &Address> {
        self.to.iter().chain(&self.cc).chain(&self.bcc)
    }

    /// Whom it is to, as a row or a card says it: the first recipient and how many more.
    pub fn to_line(&self) -> String {
        let mut all = self.recipients();
        match (all.next(), all.count()) {
            (None, _) => String::new(),
            (Some(first), 0) => first.display(),
            (Some(first), more) => format!("{} +{more}", first.display()),
        }
    }

    /// The draft as a row among threads (folder `drafts`): `from` is whom it is to.
    pub fn summary(&self) -> ThreadSummary {
        ThreadSummary {
            id: self.id.clone(),
            subject: self.subject.clone(),
            folder: "drafts".into(),
            snippet: crate::text::snippet(&self.text, 200),
            from: self.recipients().next().cloned(),
            to_address: Some(crate::text::bare_email(&self.from)).filter(|f| !f.is_empty()),
            message_count: 1,
            unread: false,
            has_attachments: !self.attachments.is_empty(),
            last_at: self.updated_at,
        }
    }
}

/// A change to a draft: only the fields that are set change.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DraftEdit {
    pub from: Option<String>,
    pub to: Option<Vec<String>>,
    pub cc: Option<Vec<String>>,
    pub bcc: Option<Vec<String>>,
    pub subject: Option<String>,
    pub text: Option<String>,
    /// The IDs of the draft's files that stay; None keeps them all.
    pub keep: Option<Vec<String>>,
    /// Files to add.
    pub add: Vec<OutgoingAttachment>,
}

impl DraftEdit {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Whether it changes which files the draft carries.
    pub fn changes_files(&self) -> bool {
        self.keep.is_some() || !self.add.is_empty()
    }

    /// The draft as it stands after this change, as a message to save again, and the files of the
    /// draft that stay: iCloud Mail takes a draft whole. The caller adds the kept files' bytes and
    /// the threading.
    pub fn applied(&self, draft: &Draft) -> (SendRequest, Vec<Attachment>) {
        let list = |edit: &Option<Vec<String>>, now: &[Address]| {
            edit.clone()
                .unwrap_or_else(|| now.iter().map(Address::formatted).collect())
        };
        let from = self.from.clone().unwrap_or_else(|| draft.from.clone());
        let req = SendRequest {
            from: Some(from).filter(|f| !f.trim().is_empty()),
            to: list(&self.to, &draft.to),
            cc: list(&self.cc, &draft.cc),
            bcc: list(&self.bcc, &draft.bcc),
            subject: self.subject.clone().unwrap_or_else(|| draft.subject.clone()),
            text: self.text.clone().unwrap_or_else(|| draft.text.clone()),
            reply_to_message_id: None,
            attachments: self.add.clone(),
        };
        let kept = draft
            .attachments
            .iter()
            .filter(|a| self.keep.as_ref().is_none_or(|keep| keep.contains(&a.id)))
            .cloned()
            .collect();
        (req, kept)
    }
}

/// Why a draft that shows files in its text (a picture in the middle of a letter) is not changed
/// here: iCloud Mail takes a changed draft whole, as plain parts and attached files.
pub fn inline_refusal(id: &str, names: &[String]) -> String {
    format!(
        "draft {id} shows {} in its text, which a change made here would drop: change it in iCloud Mail",
        names.join(", ")
    )
}

/// What a send answers with.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SendResponse {
    /// The thread a reply went into; absent for a new message, which iCloud names no thread for.
    pub thread_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThreadDetail {
    pub thread: ThreadSummary,
    pub messages: Vec<Message>,
}

impl ThreadDetail {
    /// The message a reply answers: the latest one you received, else the latest one.
    pub fn reply_target(&self) -> Option<&Message> {
        self.messages
            .iter()
            .rev()
            .find(|m| !m.outgoing)
            .or(self.messages.last())
    }
}

/// Downloaded file contents and the name the message gave them.
#[derive(Debug, Clone)]
pub struct Download {
    pub bytes: Vec<u8>,
    pub content_type: Option<String>,
    pub filename: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_change_names_only_what_changes() {
        let who = |email: &str, name: Option<&str>| Address {
            name: name.map(str::to_string),
            email: email.into(),
        };
        let draft = Draft {
            id: "draft:1".into(),
            from: "Me <me@example.org>".into(),
            to: vec![who("ann@example.net", Some("Ann")), who("bo@example.net", None)],
            cc: vec![who("cy@example.net", None)],
            subject: "Plan".into(),
            text: "First go.\n\nOn Monday, Ann wrote:\n> what is the plan?".into(),
            attachments: vec![
                Attachment {
                    id: "a1".into(),
                    filename: "a.pdf".into(),
                    ..Default::default()
                },
                Attachment {
                    id: "a2".into(),
                    filename: "b.pdf".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(draft.to_line(), "Ann +2");
        let row = draft.summary();
        assert_eq!((row.folder.as_str(), row.snippet.as_str()), ("drafts", "First go."));
        assert_eq!(row.to_address.as_deref(), Some("me@example.org"));
        assert!(row.has_attachments);
        assert_eq!(row.from.as_ref().map(|a| a.email.as_str()), Some("ann@example.net"));

        // Nothing set: the draft saved again is the draft.
        let none = DraftEdit::default();
        assert!(none.is_empty() && !none.changes_files());
        let (req, kept) = none.applied(&draft);
        assert_eq!(req.to, ["Ann <ann@example.net>", "bo@example.net"]);
        assert_eq!(
            (req.from.as_deref(), req.subject.as_str()),
            (Some("Me <me@example.org>"), "Plan")
        );
        assert_eq!(kept.len(), 2);

        let edit = DraftEdit {
            cc: Some(Vec::new()),
            subject: Some("Plan B".into()),
            keep: Some(vec!["a2".into()]),
            ..Default::default()
        };
        assert!(edit.changes_files());
        let (req, kept) = edit.applied(&draft);
        assert!(req.cc.is_empty());
        assert_eq!(
            (req.subject.as_str(), req.text.as_str()),
            ("Plan B", draft.text.as_str())
        );
        assert_eq!(kept.iter().map(|a| a.filename.as_str()).collect::<Vec<_>>(), ["b.pdf"]);
    }

    #[test]
    fn a_preview_carries_the_message_and_never_the_files() {
        let req = SendRequest {
            to: vec!["a@b.c".into()],
            text: "hi".into(),
            attachments: vec![OutgoingAttachment {
                filename: "a.bin".into(),
                mime_type: "application/octet-stream".into(),
                content: vec![0, 255, 1],
            }],
            ..Default::default()
        };
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(
            v,
            serde_json::json!({ "to": ["a@b.c"], "cc": [], "bcc": [], "subject": "", "text": "hi" })
        );
    }
}
