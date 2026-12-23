//! `icloud mail watch`: one JSON object a line for each Inbox thread as mail comes into it, for a program that
//! wants to be told (an agent's inbox) rather than ask. The loop is cloudmail v0.9.0's `watch`
//! (`crates/cloudmail/src/mail.rs`), which asked its own worker; here it asks iCloud Mail's Inbox listing
//! (`thread/search` with `since`).
//!
//! It only reads: nothing is marked read, moved or saved, here or in iCloud.

use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use icloud_app::push::Wake;
use serde::Serialize;

use crate::error::Result;
use crate::service::Mail;
use crate::types::ThreadSummary;

/// Most threads one look asks for at a time.
pub const PAGE: u32 = 100;

/// Parses a positive duration such as `"90s"`, `"30m"`, `"2h"`, `"1h30m"`, `"500ms"`, or `"1d"`.
pub fn parse_duration(s: &str) -> std::result::Result<Duration, String> {
    let bad = || format!("expected a positive duration like 90s, 30m, 2h or 1h30m, not \"{s}\"");
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(bad());
    }
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    let mut total_ms: u64 = 0;
    while i < bytes.len() {
        let num_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == num_start {
            return Err(bad());
        }
        let n: u64 = trimmed[num_start..i].parse().map_err(|_| bad())?;
        let unit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        let mult_ms: u64 = match &trimmed[unit_start..i] {
            "ms" => 1,
            "s" => 1_000,
            "m" => 60_000,
            "h" => 3_600_000,
            "d" => 86_400_000,
            "w" => 7 * 86_400_000,
            _ => return Err(bad()),
        };
        let part = n.checked_mul(mult_ms).ok_or_else(bad)?;
        total_ms = total_ms.checked_add(part).ok_or_else(bad)?;
    }
    if total_ms == 0 {
        return Err(bad());
    }
    Ok(Duration::from_millis(total_ms))
}

/// Filter for `icloud mail watch --thread <ID>`.
///
/// Normalizes valid iCloud thread/message IDs to their Inbox form so a thread ID from Archive,
/// Sent, or `icloud mail reply` matches replies arriving in Inbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadFilter(String);

impl ThreadFilter {
    pub fn parse(raw: &str) -> std::result::Result<Self, &'static str> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("--thread cannot be empty");
        }
        let normalized = Mail::moved_id(trimmed, "inbox").unwrap_or_else(|| trimmed.to_string());
        Ok(Self(normalized))
    }

    pub fn matches(&self, id: &str) -> bool {
        id == self.0
    }
}

/// Earliest wake time between a retry backoff and an overall watch deadline.
pub fn next_wake(retry: Option<Instant>, deadline: Option<Instant>) -> Option<Instant> {
    match (retry, deadline) {
        (Some(r), Some(d)) => Some(r.min(d)),
        (r, d) => r.or(d),
    }
}

/// True once the watch deadline has been reached (either by clock or by a `Wake::Due` for it).
pub fn timed_out(now: Instant, deadline: Option<Instant>, retry: Option<Instant>, wake: Wake) -> bool {
    deadline.is_some_and(|d| now >= d || (wake == Wake::Due && retry.is_none_or(|r| d <= r)))
}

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

/// One deleted/removed Inbox thread line (deleted or moved out of Inbox).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Deleted {
    pub source: &'static str,
    pub change: &'static str,
    pub id: String,
    pub at: i64,
}

impl Deleted {
    pub fn of(id: String, at: i64) -> Self {
        Self {
            source: "mail",
            change: "deleted",
            id,
            at,
        }
    }
}

/// Snapshot of known Inbox thread IDs and their `last_at` timestamps.
pub fn snapshot_map(threads: &[ThreadSummary]) -> BTreeMap<String, i64> {
    threads.iter().map(|t| (t.id.clone(), t.last_at)).collect()
}

/// Thread IDs previously in `known` that vanished from `current`, ignoring threads strictly older than
/// a full page's floor so page-1 roll-off never produces false deletions.
pub fn removed_ids(known: &BTreeMap<String, i64>, current: &[ThreadSummary], full_page: bool) -> Vec<String> {
    let present: HashSet<&str> = current.iter().map(|t| t.id.as_str()).collect();
    let oldest = current.iter().map(|t| t.last_at).min();
    known
        .iter()
        .filter(|(id, last_at)| {
            !present.contains(id.as_str()) && !(full_page && oldest.is_some_and(|floor| **last_at <= floor))
        })
        .map(|(id, _)| id.clone())
        .collect()
}

/// Fetch the current top Inbox page (for deletion reconciliation) plus every thread newer than `since`,
/// paging further back only when a burst fills the entire first page.
pub fn page_and_changes_since(
    since: i64,
    fetch: impl Fn(Option<i64>, Option<i64>, u32) -> Result<Vec<ThreadSummary>>,
) -> Result<(Vec<ThreadSummary>, Vec<ThreadSummary>)> {
    let top = fetch(None, None, PAGE)?;
    let mut changed: Vec<ThreadSummary> = top.iter().filter(|t| t.last_at > since).cloned().collect();
    let full = top.len() == PAGE as usize;
    let mut before = top.iter().map(|t| t.last_at).min().map(|oldest| oldest + 1);
    if full && top.iter().all(|t| t.last_at > since) {
        while let Some(b) = before {
            let page = fetch(Some(since), Some(b), PAGE)?;
            let page_full = page.len() == PAGE as usize;
            let next = page.iter().map(|t| t.last_at).min().map(|oldest| oldest + 1);
            for t in page {
                if t.last_at > since && !changed.iter().any(|x| x.id == t.id) {
                    changed.push(t);
                }
            }
            match next {
                Some(n) if page_full && n < b => before = Some(n),
                _ => break,
            }
        }
    }
    changed.sort_by_key(|t| t.last_at);
    Ok((top, changed))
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

    #[test]
    fn removed_ids_reports_deleted_threads_without_false_rolloff() {
        let known = snapshot_map(&[thread(30), thread(20), thread(5)]);
        let current = vec![thread(30), thread(10)];
        // Full page with floor 10: t20 (20 >= 10) disappeared -> deleted; t5 (5 < 10) aged off -> not deleted.
        assert_eq!(removed_ids(&known, &current, true), vec!["t20"]);
        // Partial page (entire inbox fits): both t20 and t5 are gone.
        assert_eq!(removed_ids(&known, &current, false), vec!["t20", "t5"]);
        let v = serde_json::to_value(Deleted::of("t20".into(), 99)).unwrap();
        assert_eq!(
            v,
            serde_json::json!({ "source": "mail", "change": "deleted", "id": "t20", "at": 99 })
        );
    }

    #[test]
    fn parse_duration_accepts_units_and_rejects_invalid_values() {
        assert_eq!(parse_duration("500ms"), Ok(Duration::from_millis(500)));
        assert_eq!(parse_duration("90s"), Ok(Duration::from_secs(90)));
        assert_eq!(parse_duration("30m"), Ok(Duration::from_secs(1_800)));
        assert_eq!(parse_duration("2h"), Ok(Duration::from_secs(7_200)));
        assert_eq!(parse_duration("1h30m"), Ok(Duration::from_secs(5_400)));
        assert_eq!(parse_duration("1s500ms"), Ok(Duration::from_millis(1_500)));
        assert_eq!(parse_duration("1d"), Ok(Duration::from_secs(86_400)));
        assert_eq!(parse_duration("1w2d"), Ok(Duration::from_secs(9 * 86_400)));
        assert_eq!(parse_duration(" 45s "), Ok(Duration::from_secs(45)));
        for bad in [
            "",
            "   ",
            "0s",
            "0ms",
            "0h0m",
            "-5s",
            "30",
            "s",
            "ms",
            "10min",
            "1.5s",
            "10 s",
            "5µs",
            "99999999999999999999s",
            "999999999999999h",
        ] {
            assert!(parse_duration(bad).is_err(), "expected error for {bad:?}");
        }
    }

    #[test]
    fn thread_filter_normalizes_mailboxes_and_rejects_empty() {
        assert!(ThreadFilter::parse("").is_err());
        assert!(ThreadFilter::parse("   ").is_err());

        let plain = ThreadFilter::parse(" t7 ").unwrap();
        assert!(plain.matches("t7"));
        assert!(!plain.matches("t8"));

        let mk = |folder: &str, tid: &str| {
            let bytes = serde_json::to_vec(&serde_json::json!({ "f": folder, "t": tid })).unwrap();
            format!("t{}", icloud_session::base64::encode_url_safe_no_pad(bytes))
        };
        let inbox = mk("INBOX", "t-lunch");
        let archive = mk("Archive", "t-lunch");
        let sent = mk("Sent Messages", "t-lunch");
        let other = mk("INBOX", "t-news");

        for raw in [&inbox, &archive, &sent, &format!("{inbox}/m123")] {
            let f = ThreadFilter::parse(raw).unwrap();
            assert!(f.matches(&inbox), "{raw} should match inbox id");
            assert!(!f.matches(&other), "{raw} should not match other thread");
        }
    }

    #[test]
    fn timeout_helpers_distinguish_deadline_from_retry_and_push_wakes() {
        let base = Instant::now();
        let soon = base + Duration::from_secs(5);
        let later = base + Duration::from_secs(20);

        assert_eq!(next_wake(None, None), None);
        assert_eq!(next_wake(Some(soon), None), Some(soon));
        assert_eq!(next_wake(None, Some(later)), Some(later));
        assert_eq!(next_wake(Some(soon), Some(later)), Some(soon));
        assert_eq!(next_wake(Some(later), Some(soon)), Some(soon));

        // No deadline never times out.
        assert!(!timed_out(later, None, None, Wake::Due));
        // Push or interval wake before deadline does not time out.
        assert!(!timed_out(base, Some(later), None, Wake::Changed));
        assert!(!timed_out(base, Some(later), None, Wake::Look));
        // Retry due before deadline does not time out.
        assert!(!timed_out(base, Some(later), Some(soon), Wake::Due));
        // Deadline due (with no retry or earlier than retry) times out.
        assert!(timed_out(base, Some(soon), None, Wake::Due));
        assert!(timed_out(base, Some(soon), Some(later), Wake::Due));
        // Clock at or past deadline always times out.
        assert!(timed_out(later, Some(soon), Some(soon), Wake::Changed));
    }
}
