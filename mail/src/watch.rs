//! `icloud-mail watch`: one JSON object a line for each Inbox thread as mail comes into it, for a program that
//! wants to be told (an agent's inbox) rather than ask. The loop is cloud-mail v0.9.0's `watch`
//! (`crates/cloudmail/src/mail.rs`), which asked its own worker; here it asks iCloud Mail's Inbox listing
//! (`thread/search` with `since`).
//!
//! It only reads: nothing is marked read, moved or saved, here or in iCloud.

use serde::Serialize;

use crate::error::Result;
use crate::types::ThreadSummary;

/// Most threads one look asks for at a time.
pub const PAGE: u32 = 100;

/// One line. `source`, `id`, `at`, `from` and `text` are the fields every app's `watch` gives.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Line {
    pub source: &'static str,
    /// The thread, as `thread read` and `open` take it.
    pub id: String,
    /// When its last message came (Unix ms).
    pub at: i64,
    /// Who it is from: the name, or the address of a sender with none.
    pub from: String,
    pub subject: String,
    /// Its first words.
    pub text: String,
    pub unread: bool,
}

impl Line {
    pub fn of(t: &ThreadSummary) -> Line {
        Line {
            source: "mail",
            id: t.id.clone(),
            at: t.last_at,
            from: t.sender().unwrap_or_default(),
            subject: t.subject.clone(),
            text: t.snippet.clone(),
            unread: t.unread,
        }
    }
}

/// Every thread with mail after `since`, oldest first, paging back so that more than one page of them
/// at once is not lost. `fetch` lists the Inbox, newest first: `(since, before, limit)`.
pub fn changes_since(
    since: i64,
    fetch: impl Fn(Option<i64>, Option<i64>, u32) -> Result<Vec<ThreadSummary>>,
) -> Result<Vec<ThreadSummary>> {
    let mut all: Vec<ThreadSummary> = Vec::new();
    let mut before: Option<i64> = None;
    loop {
        let page = fetch(Some(since), before, PAGE)?;
        let full = page.len() == PAGE as usize;
        // `before` is exclusive, so step back to just past the oldest one seen; ids dedupe the overlap.
        let next = page.iter().map(|t| t.last_at).min().map(|oldest| oldest + 1);
        for t in page {
            if !all.iter().any(|x| x.id == t.id) {
                all.push(t);
            }
        }
        match next {
            Some(n) if full && before.is_none_or(|b| n < b) => before = Some(n),
            _ => break,
        }
    }
    // The service is asked for what is after `since`; one that answers with more is not believed.
    all.retain(|t| t.last_at > since);
    all.sort_by_key(|t| t.last_at);
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(n: i64) -> ThreadSummary {
        ThreadSummary {
            id: format!("t{n}"),
            subject: format!("Subject {n}"),
            snippet: "First words".into(),
            last_at: n,
            unread: true,
            ..Default::default()
        }
    }

    #[test]
    fn a_burst_larger_than_a_page_is_read_whole_oldest_first() {
        let inbox: Vec<ThreadSummary> = (1..=250).map(thread).collect();
        let asked = std::cell::RefCell::new(Vec::new());
        let fetch = |since: Option<i64>, before: Option<i64>, limit: u32| {
            asked.borrow_mut().push(before);
            let mut page: Vec<ThreadSummary> = inbox
                .iter()
                .filter(|t| since.is_none_or(|s| t.last_at > s) && before.is_none_or(|b| t.last_at < b))
                .cloned()
                .collect();
            page.sort_by_key(|t| std::cmp::Reverse(t.last_at));
            page.truncate(limit as usize);
            Ok(page)
        };
        let found = changes_since(10, fetch).unwrap();
        assert_eq!(found.len(), 240);
        assert_eq!((found[0].last_at, found[239].last_at), (11, 250));
        assert_eq!(asked.borrow().len(), 3, "{:?}", asked.borrow());
        assert!(changes_since(250, fetch).unwrap().is_empty());
    }

    #[test]
    fn a_line_is_one_json_object_with_the_fields_every_watch_gives() {
        let v = serde_json::to_value(Line::of(&thread(7))).unwrap();
        assert_eq!(
            v,
            serde_json::json!({ "source": "mail", "id": "t7", "at": 7, "from": "", "subject": "Subject 7",
                "text": "First words", "unread": true })
        );
        assert!(!serde_json::to_string(&Line::of(&thread(7))).unwrap().contains('\n'));
    }
}
