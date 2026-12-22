//! One-way Markdown mirror of iCloud Mail (`icloud mail sync`) and Markdown draft
//! file parsing (`icloud mail send --draft-file`).
//!
//! Mirror layout under `--dir` (default `~/Mail/iCloud`, dirs `0700`, files `0600`):
//! - `<mailbox>/<YYYY-MM-DD>-<slug>-<tid>.md`: read-only per-thread Markdown with YAML frontmatter
//!   and clean plain-text message bodies (never raw HTML).
//! - `Drafts/`: kept ready for user/agent Markdown drafts, never pruned by `sync`.
//! - `_status.json`: last sync timestamp, synced mailboxes, and counts.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use icloud_app::push::{Topic, Waiter};
use icloud_session::cli::EXIT_ERROR;
use icloud_session::output::{CliError, Response};
use jiff::Timestamp;
use serde::Serialize;
use serde_json::json;

use crate::cli::{Ctx, Folder, SyncArgs, failure, other, usage};
use crate::error::Error;
use crate::render::{self, plural};
use crate::service::{LIST_LIMIT, ThreadQuery};
use crate::text::{format_addresses, human_size, local_zone};
use crate::types::{Address, ThreadDetail, ThreadSummary};
use crate::watch;

/// What a Markdown draft file (`--draft-file`) specifies in its YAML frontmatter and body.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DraftFile {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub from: Option<String>,
    pub subject: Option<String>,
    pub reply_to: Option<String>,
    pub reply_all: bool,
    pub no_quote: bool,
    pub attach: Vec<PathBuf>,
    pub body: String,
}

#[derive(Debug, Serialize)]
struct StatusFile {
    synced_at: String,
    mailboxes: Vec<String>,
    threads: usize,
    written: usize,
    removed: usize,
}

/// Default mirror directory: `~/Mail/iCloud` via `$HOME`.
pub fn default_dir() -> Result<PathBuf, CliError> {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .ok_or_else(|| other("no home directory (no $HOME)").hint("pass --dir PATH"))?;
    Ok(PathBuf::from(home).join("Mail").join("iCloud"))
}

fn io_err(msg: impl Into<String>) -> CliError {
    CliError::new("io", EXIT_ERROR, msg)
}

fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    if !dir.exists() {
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

/// Writes `bytes` atomically with mode `0600` (temp file beside `path`, then rename).
/// Returns `Ok(true)` if the file was written/updated, `Ok(false)` if unchanged.
fn write_private_if_changed(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    if let Ok(meta) = fs::metadata(path)
        && meta.is_file()
        && (meta.permissions().mode() & 0o777) == 0o600
        && fs::read(path).ok().as_deref() == Some(bytes)
    {
        return Ok(false);
    }
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let tmp = dir.join(format!(".tmp-{}", icloud_session::uuid::Uuid::new_v4().simple()));
    let mut f = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    let res = (|| {
        f.write_all(bytes)?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res.map(|()| true)
}

/// Deterministic 10-hex-char identifier from an arbitrary thread ID (avoids base64 prefix collisions).
fn short_id(id: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in id.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    // SplitMix64 finalizer for uniform low bits.
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^= h >> 31;
    format!("{:010x}", h & 0x00ff_ffff_ffff)
}

/// Lowercase ASCII filename slug, capped at 48 bytes.
fn slugify(s: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(48);
    let mut prev_dash = true;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn yaml_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn ymd_from_ms(ms: i64) -> String {
    Timestamp::from_millisecond(ms)
        .ok()
        .map(|t| t.to_zoned_datetime(local_zone()).strftime("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "0000-00-00".to_string())
}

fn rfc3339_from_ms(ms: i64) -> String {
    Timestamp::from_millisecond(ms)
        .ok()
        .map(|t| {
            t.to_zoned_datetime(jiff::tz::TimeZone::UTC)
                .strftime("%Y-%m-%dT%H:%M:%SZ")
                .to_string()
        })
        .unwrap_or_default()
}

fn message_stamp(ms: i64) -> String {
    Timestamp::from_millisecond(ms)
        .ok()
        .map(|t| t.to_zoned_datetime(local_zone()).strftime("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

fn now_rfc3339() -> String {
    Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .strftime("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

/// Filename for a mirrored thread: `<YYYY-MM-DD>-<slug>-<tid>.md`.
pub fn thread_filename(detail: &ThreadDetail) -> String {
    let date = ymd_from_ms(detail.thread.last_at);
    let slug = slugify(&detail.thread.subject, "no-subject");
    let tid = short_id(&detail.thread.id);
    format!("{date}-{slug}-{tid}.md")
}

/// Collects recipients for frontmatter `to:` from the thread's messages or `to_address`.
fn thread_recipients(detail: &ThreadDetail) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    if let Some(last) = detail.messages.last() {
        for addr in &last.to {
            let formatted = render::clean_line(&addr.formatted());
            if !formatted.is_empty() && seen.insert(formatted.to_ascii_lowercase()) {
                out.push(formatted);
            }
        }
    }
    if out.is_empty()
        && let Some(addr) = detail.thread.to_address.as_deref()
    {
        let clean = render::clean_line(addr);
        if !clean.is_empty() {
            out.push(clean);
        }
    }
    out
}

/// Renders one thread as read-only Markdown with YAML frontmatter and clean plain-text bodies.
pub fn render_thread(detail: &ThreadDetail, mailbox: &str) -> String {
    let t = &detail.thread;
    let subject = render::clean_line(&t.subject);
    let from = t
        .from
        .as_ref()
        .map(Address::formatted)
        .or_else(|| detail.messages.first().map(|m| m.from.formatted()))
        .map(|s| render::clean_line(&s))
        .unwrap_or_default();
    let to = thread_recipients(detail);
    let date = rfc3339_from_ms(t.last_at);
    let has_attachments = t.has_attachments || detail.messages.iter().any(|m| m.attachments.iter().any(|a| !a.inline));

    let mut out = String::new();
    out.push_str("---\n");
    out.push_str(&format!("id: {}\n", yaml_quote(&t.id)));
    out.push_str(&format!("mailbox: {mailbox}\n"));
    out.push_str(&format!("subject: {}\n", yaml_quote(&subject)));
    out.push_str(&format!("from: {}\n", yaml_quote(&from)));
    if to.is_empty() {
        out.push_str("to: []\n");
    } else {
        out.push_str("to:\n");
        for addr in &to {
            out.push_str(&format!("  - {}\n", yaml_quote(addr)));
        }
    }
    out.push_str(&format!("date: {}\n", yaml_quote(&date)));
    out.push_str(&format!("unread: {}\n", t.unread));
    out.push_str(&format!("has_attachments: {has_attachments}\n"));
    out.push_str("---\n\n");

    let heading = if subject.is_empty() {
        "(no subject)"
    } else {
        subject.as_str()
    };
    out.push_str(&format!("# {heading}\n"));

    for (idx, m) in detail.messages.iter().enumerate() {
        if idx > 0 {
            out.push_str("\n---\n");
        }
        let sender = render::clean_line(&m.from.formatted());
        let sent_tag = if m.outgoing { " (sent)" } else { "" };
        let when = message_stamp(m.date);
        out.push_str(&format!("\n## {sender}{sent_tag} — {when}\n\n"));
        if !m.to.is_empty() {
            out.push_str(&format!("To: {}\n", render::clean_line(&format_addresses(&m.to))));
        }
        if !m.cc.is_empty() {
            out.push_str(&format!("Cc: {}\n", render::clean_line(&format_addresses(&m.cc))));
        }
        let atts: Vec<String> = m
            .attachments
            .iter()
            .filter(|a| !a.inline)
            .map(|a| {
                format!(
                    "{} ({}, {})",
                    render::clean_line(&a.filename),
                    render::clean_line(&a.mime_type),
                    human_size(a.size)
                )
            })
            .collect();
        if !atts.is_empty() {
            out.push_str(&format!("Attachments: {}\n", atts.join(", ")));
        }
        let body = render::clean(m.plain_text().trim_end());
        if !body.is_empty() {
            out.push_str(&format!("\n{body}\n"));
        }
    }
    out
}

/// Lists up to `limit` threads in a single mailbox, paging backwards if `limit > LIST_LIMIT`.
fn list_mailbox_threads(ctx: &Ctx, mailbox: &str, limit: u32) -> Result<Vec<ThreadSummary>, Error> {
    let want = limit as usize;
    let mut threads = Vec::new();
    let mut seen = HashSet::new();
    let mut before: Option<i64> = None;
    let mut overlap = 0usize;
    loop {
        let remaining = want - threads.len();
        let page = (remaining + overlap).min(LIST_LIMIT as usize) as u32;
        let more = ctx.mail.threads(&ThreadQuery {
            folder: mailbox.into(),
            q: None,
            before,
            since: None,
            limit: page,
            unread: false,
        })?;
        let full_page = more.len() as u32 >= page.max(1);
        let older = more.last().map(|t| t.last_at);
        let mut added = 0;
        for t in more {
            if !seen.insert(t.id.clone()) {
                continue;
            }
            if threads.len() < want {
                threads.push(t);
                added += 1;
            }
        }
        if threads.len() >= want || !full_page {
            break;
        }
        if older.is_none() || (before.is_some() && older >= before) {
            break;
        }
        let next_before = older.and_then(|o| o.checked_add(1));
        before = match (before, next_before) {
            (Some(prev), Some(cand)) if cand < prev && added > 0 => {
                overlap = 1;
                Some(cand)
            }
            (None, Some(cand)) if added > 0 => {
                overlap = 1;
                Some(cand)
            }
            _ => {
                overlap = 0;
                older
            }
        };
    }
    Ok(threads)
}

/// Fetches thread details in parallel chunks of 8; skips threads that vanished mid-sync.
fn fetch_details(ctx: &Ctx, summaries: &[ThreadSummary]) -> Result<Vec<ThreadDetail>, Error> {
    let mut details = Vec::with_capacity(summaries.len());
    for chunk in summaries.chunks(8) {
        let fetched: Vec<crate::error::Result<ThreadDetail>> = std::thread::scope(|s| {
            let handles: Vec<_> = chunk.iter().map(|t| s.spawn(|| ctx.mail.thread(&t.id))).collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| Err(Error::Unexpected("thread fetch panicked".into())))
                })
                .collect()
        });
        for (summary, res) in chunk.iter().zip(fetched) {
            match res {
                Ok(mut detail) => {
                    // Preserve listing metadata (unread/folder/last_at) cleanly.
                    detail.thread.folder = summary.folder.clone();
                    details.push(detail);
                }
                Err(e) if e.is_not_found() => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(details)
}

struct MailboxSyncResult {
    summaries: Vec<ThreadSummary>,
    files: HashMap<String, PathBuf>,
    written: usize,
    removed: usize,
}

fn sync_mailbox(ctx: &Ctx, root: &Path, mailbox: &str, limit: u32) -> Result<MailboxSyncResult, CliError> {
    let folder_dir = root.join(mailbox);
    ensure_private_dir(&folder_dir).map_err(|e| io_err(format!("cannot create {}: {e}", folder_dir.display())))?;

    let summaries = list_mailbox_threads(ctx, mailbox, limit).map_err(failure)?;
    let details = fetch_details(ctx, &summaries).map_err(failure)?;

    let mut kept: HashSet<OsString> = HashSet::with_capacity(details.len());
    let mut files = HashMap::with_capacity(details.len());
    let mut written = 0usize;

    for detail in &details {
        let name = thread_filename(detail);
        let path = folder_dir.join(&name);
        let md = render_thread(detail, mailbox);
        if write_private_if_changed(&path, md.as_bytes())
            .map_err(|e| io_err(format!("cannot write {}: {e}", path.display())))?
        {
            written += 1;
        }
        kept.insert(OsString::from(name));
        files.insert(detail.thread.id.clone(), path);
    }

    let removed = prune_stale_md(&folder_dir, &kept)?;
    Ok(MailboxSyncResult {
        summaries,
        files,
        written,
        removed,
    })
}

fn prune_stale_md(dir: &Path, kept: &HashSet<OsString>) -> Result<usize, CliError> {
    let mut removed = 0usize;
    let entries = fs::read_dir(dir).map_err(|e| io_err(format!("cannot read {}: {e}", dir.display())))?;
    for entry in entries {
        let entry = entry.map_err(|e| io_err(format!("cannot read {}: {e}", dir.display())))?;
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        if s.starts_with('.') || !s.ends_with(".md") {
            continue;
        }
        if !kept.contains(&name)
            && entry.file_type().is_ok_and(|ft| ft.is_file())
            && fs::remove_file(entry.path()).is_ok()
        {
            removed += 1;
        }
    }
    Ok(removed)
}

fn write_status(
    root: &Path,
    mailboxes: &[&str],
    threads: usize,
    written: usize,
    removed: usize,
) -> Result<(), CliError> {
    let status = StatusFile {
        synced_at: now_rfc3339(),
        mailboxes: mailboxes.iter().map(|m| (*m).to_string()).collect(),
        threads,
        written,
        removed,
    };
    let path = root.join("_status.json");
    icloud_app::store::write_json(&path, &status).map_err(|e| io_err(format!("cannot write {}: {e}", path.display())))
}

fn sync_mailboxes(folder: Folder) -> &'static [&'static str] {
    match folder {
        Folder::Inbox => &["inbox"],
        Folder::Archive => &["archive"],
        Folder::Sent => &["sent"],
        Folder::All => &["inbox", "archive", "sent"],
    }
}

/// `icloud mail sync`: 1-way Markdown mirror of iCloud Mail threads (optionally `--follow`).
pub fn sync(ctx: &Ctx, a: &SyncArgs) -> crate::cli::Outcome {
    if a.limit == 0 {
        return Err(usage("--limit must be at least 1, not 0"));
    }
    if !(1..=3600).contains(&a.interval) {
        return Err(usage(format!(
            "--interval must be 1 to 3600 seconds, not {}",
            a.interval
        )));
    }
    let root = match &a.dir {
        Some(p) => p.clone(),
        None => default_dir()?,
    };
    ensure_private_dir(&root).map_err(|e| io_err(format!("cannot create {}: {e}", root.display())))?;
    let drafts_dir = root.join("Drafts");
    ensure_private_dir(&drafts_dir).map_err(|e| io_err(format!("cannot create {}: {e}", drafts_dir.display())))?;

    let mailboxes = sync_mailboxes(a.mailbox);
    let mut total_written = 0usize;
    let mut total_removed = 0usize;
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut inbox_summaries = Vec::new();
    let mut inbox_files: HashMap<String, PathBuf> = HashMap::new();

    for &mb in mailboxes {
        let res = sync_mailbox(ctx, &root, mb, a.limit)?;
        total_written += res.written;
        total_removed += res.removed;
        counts.insert(mb, res.files.len());
        if mb == "inbox" {
            inbox_summaries = res.summaries;
            inbox_files = res.files;
        }
    }

    let total_threads: usize = counts.values().sum();
    write_status(&root, mailboxes, total_threads, total_written, total_removed)?;

    if a.follow && a.max_polls != Some(0) {
        let mut since = inbox_summaries.iter().map(|t| t.last_at).max().unwrap_or(0);
        let mut known = watch::snapshot_map(&inbox_summaries);
        let interval = Duration::from_secs(a.interval);
        let mut waiter = Waiter::new(&[Topic::Mail], interval);
        let mut polls = 0u64;
        let mut failures = 0u32;

        if !ctx.mode.is_machine() {
            eprintln!("Following iCloud Mail into {} (Ctrl+C to stop)…", root.display());
        }

        let fetch_inbox = |since: Option<i64>, before: Option<i64>, limit: u32| {
            ctx.mail.threads(&ThreadQuery {
                folder: "inbox".into(),
                since,
                before,
                limit,
                ..Default::default()
            })
        };

        while a.max_polls.is_none_or(|m| polls < m) {
            let retry = (failures > 0).then(|| Instant::now() + interval * failures.clamp(1, 6));
            waiter.wait(retry);

            let step: Result<(usize, usize), CliError> = (|| {
                let mut w = 0usize;
                let mut r = 0usize;
                if mailboxes.contains(&"inbox") {
                    let (top, changed) = watch::page_and_changes_since(since, fetch_inbox).map_err(failure)?;
                    let full_page = top.len() == watch::PAGE as usize;
                    let inbox_dir = root.join("inbox");
                    for t in &changed {
                        match ctx.mail.thread(&t.id) {
                            Ok(mut detail) => {
                                detail.thread.folder = "inbox".into();
                                let new_path = inbox_dir.join(thread_filename(&detail));
                                let md = render_thread(&detail, "inbox");
                                if write_private_if_changed(&new_path, md.as_bytes())
                                    .map_err(|e| io_err(format!("cannot write {}: {e}", new_path.display())))?
                                {
                                    w += 1;
                                }
                                if let Some(old_path) = inbox_files.insert(t.id.clone(), new_path.clone())
                                    && old_path != new_path
                                    && fs::remove_file(&old_path).is_ok()
                                {
                                    r += 1;
                                }
                            }
                            Err(e) if e.is_not_found() => {}
                            Err(e) => return Err(failure(e)),
                        }
                        since = since.max(t.last_at);
                    }
                    let removed_ids = watch::removed_ids(&known, &top, full_page);
                    for id in &removed_ids {
                        if let Some(old_path) = inbox_files.remove(id)
                            && fs::remove_file(&old_path).is_ok()
                        {
                            r += 1;
                        }
                    }
                    known = watch::snapshot_map(&top);
                    counts.insert("inbox", inbox_files.len());

                    if a.mailbox == Folder::All && (!changed.is_empty() || !removed_ids.is_empty()) {
                        for &mb in &["archive", "sent"] {
                            match sync_mailbox(ctx, &root, mb, a.limit) {
                                Ok(res) => {
                                    w += res.written;
                                    r += res.removed;
                                    counts.insert(mb, res.files.len());
                                }
                                Err(e) => {
                                    icloud_app::cli::warning(&format!("could not refresh {mb}: {}", e.message));
                                }
                            }
                        }
                    }
                } else {
                    for &mb in mailboxes {
                        let res = sync_mailbox(ctx, &root, mb, a.limit)?;
                        w += res.written;
                        r += res.removed;
                        counts.insert(mb, res.files.len());
                    }
                }
                Ok((w, r))
            })();

            match step {
                Ok((w, r)) => {
                    failures = 0;
                    total_written += w;
                    total_removed += r;
                    let now_threads: usize = counts.values().sum();
                    write_status(&root, mailboxes, now_threads, total_written, total_removed)?;
                }
                Err(e)
                    if matches!(
                        e.code.as_str(),
                        "sign_in_required" | "session_rejected" | "usage" | "io"
                    ) =>
                {
                    return Err(e);
                }
                Err(e) => {
                    failures += 1;
                    icloud_app::cli::warning(&format!("{} (retrying)", e.message));
                }
            }
            polls += 1;
        }
    }

    let final_threads: usize = counts.values().sum();
    let summary = format!(
        "Synced {} to {} ({} written, {} removed)",
        plural(final_threads, "thread"),
        root.display(),
        total_written,
        total_removed
    );
    Ok(Response::new(
        json!({
            "dir": root,
            "mailboxes": mailboxes,
            "threads": final_threads,
            "written": total_written,
            "removed": total_removed,
        }),
        summary,
    )
    .count(final_threads))
}

// ---------- Markdown draft file parser ----------

fn unquote_yaml(raw: &str) -> Result<String, CliError> {
    let s = raw.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        let inner = &s[1..s.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => return Err(usage("unterminated escape in YAML string")),
                }
            } else {
                out.push(c);
            }
        }
        return Ok(out);
    }
    if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        return Ok(s[1..s.len() - 1].replace("''", "'"));
    }
    Ok(s.to_string())
}

/// Splits a YAML flow sequence `[a, "b, c", 'd']` into its unquoted string items.
fn parse_yaml_flow_list(raw: &str) -> Result<Vec<String>, CliError> {
    let inner = raw
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .ok_or_else(|| usage(format!("unclosed YAML list: {raw}")))?
        .trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let mut items = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in inner.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        match quote {
            Some('"') => {
                if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    quote = None;
                }
                cur.push(ch);
            }
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                }
                cur.push(ch);
            }
            None => match ch {
                '"' | '\'' => {
                    quote = Some(ch);
                    cur.push(ch);
                }
                ',' => {
                    let val = unquote_yaml(&cur)?;
                    if !val.is_empty() {
                        items.push(val);
                    }
                    cur.clear();
                }
                _ => cur.push(ch),
            },
            Some(_) => unreachable!(),
        }
    }
    if quote.is_some() {
        return Err(usage(format!("unclosed quote in YAML list: {raw}")));
    }
    let val = unquote_yaml(&cur)?;
    if !val.is_empty() {
        items.push(val);
    }
    Ok(items)
}

fn parse_yaml_bool(key: &str, raw: &str) -> Result<bool, CliError> {
    match unquote_yaml(raw)?.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" => Ok(true),
        "false" | "no" => Ok(false),
        other => Err(usage(format!("`{key}: {other}` must be true or false"))),
    }
}

fn resolve_attach_path(raw: &str, draft_path: &Path) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty())
    {
        return PathBuf::from(home).join(rest);
    }
    let p = PathBuf::from(raw);
    if p.is_absolute() {
        return p;
    }
    if let Some(parent) = draft_path.parent().filter(|d| !d.as_os_str().is_empty()) {
        let relative = parent.join(&p);
        if relative.exists() {
            return relative;
        }
    }
    p
}

/// Parses a Markdown draft file with `---` YAML frontmatter (`to`, `cc`, `bcc`, `from`, `subject`,
/// `reply_to`, `reply_all`, `no_quote`, `attach`) and body text after the closing `---`.
pub fn parse_draft_file(content: &str, draft_path: &Path) -> Result<DraftFile, CliError> {
    let normalized = content
        .strip_prefix('\u{feff}')
        .unwrap_or(content)
        .replace("\r\n", "\n");
    let mut lines = normalized.lines();
    let Some(first) = lines.next() else {
        return Err(usage("draft file is empty"));
    };
    if first.trim() != "---" {
        return Err(usage("draft file must start with YAML frontmatter delimited by ---"));
    }

    let mut fm_lines = Vec::new();
    let mut closed = false;
    let mut body_lines = Vec::new();
    for line in lines {
        if !closed {
            if line.trim() == "---" {
                closed = true;
            } else {
                fm_lines.push(line);
            }
        } else {
            body_lines.push(line);
        }
    }
    if !closed {
        return Err(usage("draft file frontmatter is missing closing ---"));
    }

    let mut draft = DraftFile::default();
    let mut active_list_key: Option<String> = None;

    for raw_line in fm_lines {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(item) = trimmed.strip_prefix("- ") {
            let Some(ref key) = active_list_key else {
                return Err(usage(format!("unexpected list item `{trimmed}` in draft frontmatter")));
            };
            let val = unquote_yaml(item)?;
            if val.is_empty() {
                continue;
            }
            match key.as_str() {
                "to" => draft.to.push(val),
                "cc" => draft.cc.push(val),
                "bcc" => draft.bcc.push(val),
                "attach" => draft.attach.push(resolve_attach_path(&val, draft_path)),
                _ => return Err(usage(format!("`{key}:` does not accept a list"))),
            }
            continue;
        }
        let Some((k, v)) = raw_line.split_once(':') else {
            return Err(usage(format!("invalid frontmatter line: `{trimmed}`")));
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        active_list_key = None;

        match key.as_str() {
            "to" | "cc" | "bcc" | "attach" => {
                if val.is_empty() {
                    active_list_key = Some(key);
                } else {
                    let items = if val.starts_with('[') {
                        parse_yaml_flow_list(val)?
                    } else {
                        let s = unquote_yaml(val)?;
                        if s.is_empty() { Vec::new() } else { vec![s] }
                    };
                    match key.as_str() {
                        "to" => draft.to.extend(items),
                        "cc" => draft.cc.extend(items),
                        "bcc" => draft.bcc.extend(items),
                        "attach" => draft
                            .attach
                            .extend(items.into_iter().map(|s| resolve_attach_path(&s, draft_path))),
                        _ => unreachable!(),
                    }
                }
            }
            "from" => {
                let s = unquote_yaml(val)?;
                if !s.is_empty() {
                    draft.from = Some(s);
                }
            }
            "subject" => {
                let s = unquote_yaml(val)?;
                if !s.is_empty() {
                    draft.subject = Some(s);
                }
            }
            "reply_to" => {
                let s = unquote_yaml(val)?;
                if !s.is_empty() {
                    draft.reply_to = Some(s);
                }
            }
            "reply_all" => draft.reply_all = parse_yaml_bool("reply_all", val)?,
            "no_quote" => draft.no_quote = parse_yaml_bool("no_quote", val)?,
            _ => {
                return Err(usage(format!("unknown frontmatter field `{key}` in draft file"))
                    .hint("allowed fields: to, cc, bcc, from, subject, reply_to, reply_all, no_quote, attach"));
            }
        }
    }

    if draft.reply_all && draft.reply_to.is_none() {
        return Err(usage("`reply_all: true` requires `reply_to:` in the draft file"));
    }

    // Drop a single leading blank line between `---` and body text, keeping the rest intact.
    let start = usize::from(body_lines.first().is_some_and(|l| l.trim().is_empty()));
    let body = body_lines[start..].join("\n");
    draft.body = body.trim_end().to_string();
    Ok(draft)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Attachment, Message};

    #[test]
    fn parses_compose_and_reply_draft_files() {
        let p = Path::new("/tmp/draft.md");
        let md = "\
---
to:
  - Ann <ann@example.com>
  - bob@example.com
cc: [\"Carol, Jr. <carol@example.com>\", dave@example.com]
bcc: eve@example.com
from: hi@ann.example
subject: \"Re: Order #42: status\"
attach:
  - /tmp/file.pdf
---

Line one.

---

Line two.
";
        let d = parse_draft_file(md, p).unwrap();
        assert_eq!(d.to, ["Ann <ann@example.com>", "bob@example.com"]);
        assert_eq!(d.cc, ["Carol, Jr. <carol@example.com>", "dave@example.com"]);
        assert_eq!(d.bcc, ["eve@example.com"]);
        assert_eq!(d.from.as_deref(), Some("hi@ann.example"));
        assert_eq!(d.subject.as_deref(), Some("Re: Order #42: status"));
        assert_eq!(d.attach, [PathBuf::from("/tmp/file.pdf")]);
        assert_eq!(d.body, "Line one.\n\n---\n\nLine two.");

        let reply_md = "---\nreply_to: t123\nreply_all: true\n---\n\nSounds good.\n";
        let r = parse_draft_file(reply_md, p).unwrap();
        assert_eq!(r.reply_to.as_deref(), Some("t123"));
        assert!(r.reply_all);
        assert_eq!(r.body, "Sounds good.");

        // Rejects missing frontmatter, unknown keys, and reply_all without reply_to.
        assert_eq!(parse_draft_file("hello", p).unwrap_err().code, "usage");
        assert_eq!(parse_draft_file("---\nsubject: x\n", p).unwrap_err().code, "usage");
        assert_eq!(
            parse_draft_file("---\nunknown: 1\n---\nhi", p).unwrap_err().code,
            "usage"
        );
        assert_eq!(
            parse_draft_file("---\nreply_all: true\n---\nhi", p).unwrap_err().code,
            "usage"
        );
    }

    #[test]
    fn renders_clean_markdown_without_raw_html() {
        let detail = ThreadDetail {
            thread: ThreadSummary {
                id: "teyJmIjoiSU5CT1giLCJ0IjoidC1sdW5jaCJ9".into(),
                subject: "Lunch: \"Menu\"\x1b[31m".into(),
                folder: "inbox".into(),
                from: Some(Address {
                    name: Some("Bob Lee".into()),
                    email: "bob@example.com".into(),
                }),
                unread: true,
                has_attachments: true,
                last_at: 1_790_000_000_000,
                ..Default::default()
            },
            messages: vec![Message {
                id: "t1/m1".into(),
                from: Address {
                    name: Some("Bob Lee".into()),
                    email: "bob@example.com".into(),
                },
                to: vec![Address {
                    name: Some("Ann".into()),
                    email: "ann@icloud.com".into(),
                }],
                subject: "Lunch".into(),
                date: 1_790_000_000_000,
                text: None,
                html: Some("<script>alert(1)</script><p>See <b>menu</b>.</p>".into()),
                attachments: vec![Attachment {
                    id: "a1".into(),
                    filename: "menu.pdf".into(),
                    mime_type: "application/pdf".into(),
                    size: 13,
                    inline: false,
                }],
                ..Default::default()
            }],
        };
        let md = render_thread(&detail, "inbox");
        assert!(md.starts_with("---\nid: \"teyJmIjoiSU5CT1giLCJ0IjoidC1sdW5jaCJ9\"\n"));
        assert!(md.contains("mailbox: inbox\n"));
        assert!(md.contains("subject: \"Lunch: \\\"Menu\\\"?[31m\"\n"));
        assert!(md.contains("unread: true\nhas_attachments: true\n"));
        assert!(md.contains("See menu."));
        assert!(!md.contains("<script>") && !md.contains("alert(1)") && !md.contains("<b>"));
        assert!(md.contains("Attachments: menu.pdf (application/pdf, 13 B)"));
    }

    #[test]
    fn thread_filenames_are_safe_and_unique() {
        let mut a = ThreadDetail {
            thread: ThreadSummary {
                id: "teyJmIjoiSU5CT1giLCJ0IjoiMSJ9".into(),
                subject: "../../Hello World!".into(),
                last_at: 1_790_000_000_000,
                ..Default::default()
            },
            messages: vec![],
        };
        let mut b = a.clone();
        b.thread.id = "teyJmIjoiSU5CT1giLCJ0IjoiMiJ9".into();
        let fa = thread_filename(&a);
        let fb = thread_filename(&b);
        assert!(fa.ends_with(".md") && !fa.contains('/') && !fa.contains(".."));
        assert!(fa.contains("-hello-world-"), "{fa}");
        assert_ne!(fa, fb);
        a.thread.subject = "   ".into();
        assert!(thread_filename(&a).contains("-no-subject-"));
    }
}
