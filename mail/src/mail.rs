//! Reading and sending mail: the commands. From cloudmail v0.9.0 `crates/cloudmail/src/mail.rs`.

use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

use icloud_session::output::{self, CliError, Response};
use serde_json::{Value, json};

use crate::attach;
use icloud_app::page::{Paging, next_meta};

use crate::cli::{
    AttachmentCommand, AttachmentKind, BodyArgs, ComposeArgs, Ctx, EditArgs, Folder, ForwardArgs, ListArgs, MoveTo,
    Outcome, RawArgs, ReplyArgs, SearchArgs, WatchArgs, failure, not_found, other, usage,
};
use crate::error::Error;
use crate::open::{self, Target};
use crate::render::{self, plural};
use crate::search::{self, SearchQuery};
use crate::service::{Mail, ThreadQuery};
use crate::sources::{self, How};
use crate::text::{
    bare_email, html_to_text, human_size, now_ms, quote, reply_subject, short_time, split_addresses, unused_path,
};
use crate::types::{OutgoingAttachment, SendRequest, ThreadDetail};
use crate::watch;
use icloud_app::push::{Topic, Waiter};

/// Names the missing object in a not-found error.
pub(crate) fn missing<'a>(what: &'a str, id: &'a str, list_hint: &'a str) -> impl FnOnce(Error) -> CliError + 'a {
    move |e| {
        if e.is_not_found() {
            not_found(format!("no {what} {id}")).hint(list_hint)
        } else {
            failure(e)
        }
    }
}

const THREAD_HINT: &str = "list threads with `icloud mail list` or `icloud mail search <words>`";

/// One page of threads as iCloud gives it, from `before` on, and the token of the next page (`b<ms>`: iCloud
/// Mail pages by time, so the next page is the threads with mail before the oldest of this one).
fn thread_page(
    ctx: &Ctx,
    a: &ListArgs,
    before: Option<i64>,
    limit: u32,
) -> Result<(Vec<crate::types::ThreadSummary>, Option<i64>), CliError> {
    let mut threads = ctx
        .mail
        .threads(&ThreadQuery {
            folder: a.mailbox.as_str().into(),
            q: None,
            before,
            since: a.since,
            limit,
            unread: a.unread,
        })
        .map_err(failure)?;
    // The page as iCloud returned it decides whether there is more.
    let full_page = threads.len() as u32 >= limit.max(1);
    let oldest = threads.last().map(|t| t.last_at);
    if a.unread {
        threads.retain(|t| t.unread);
    }
    Ok((threads, if full_page { oldest } else { None }))
}

pub fn list(ctx: &Ctx, a: &ListArgs) -> Outcome {
    let folder = a.mailbox;
    let token_before = match a.paging.token('b')? {
        Some(ms) => Some(ms.parse::<i64>().map_err(|_| {
            usage(format!("--page-token b{ms} is not a page token of this command"))
                .hint("pass the meta.next_page_token the same command printed, unchanged")
        })?),
        None => None,
    };
    let mut before = token_before.or(a.before);
    let mut threads = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let want = a.paging.size(a.limit as usize);
    // Page after page (iCloud gives at most LIST_LIMIT at a time) until `want` threads are gathered.
    let mut overlap = 0usize;
    let next = loop {
        let remaining = want - threads.len();
        let page = (remaining + overlap).min(crate::service::LIST_LIMIT as usize) as u32;
        let (more, older) = thread_page(ctx, a, before, page)?;
        let mut added = 0;
        let mut leftover = false;
        for t in more {
            if !seen.insert(t.id.clone()) {
                continue;
            }
            if threads.len() < want {
                threads.push(t);
                added += 1;
            } else {
                leftover = true;
            }
        }
        if threads.len() >= want {
            break if leftover {
                threads.last().map(|t| t.last_at)
            } else {
                older
            };
        }
        if older.is_none() || (before.is_some() && older >= before) {
            break older;
        }
        // `before` is exclusive, so step back to `oldest + 1` and dedupe to avoid skipping
        // same-timestamp threads across a page boundary; fall back to `older` if that wouldn't progress.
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
    };
    let where_ = match folder {
        Folder::All => "all folders",
        Folder::Sent => "Sent",
        f => f.as_str(),
    };
    let next_token = next.map(|before| format!("b{before}"));
    let mut summary = if threads.is_empty() {
        format!("No threads in {where_} (0)")
    } else {
        format!("{} in {where_}", plural(threads.len(), "thread"))
    };
    let mut human = if threads.is_empty() {
        format!("No threads in {where_} (0).")
    } else {
        render::threads(&threads, folder == Folder::All)
    };
    if let Some(token) = &next_token {
        summary.push_str(&format!("; more available (--page-token {token})"));
        human.push_str(&format!(
            "\nShowing {} (more available; pass --page-token {token})",
            plural(threads.len(), "thread")
        ));
    }
    sources::say(How::Listed, &threads);
    let ids = threads.iter().map(|t| t.id.clone()).collect();
    let r = Response::new(&threads, summary)
        .human(human)
        .ids(ids)
        .meta("mailbox", folder.as_str());
    Ok(next_meta(r, next_token.as_deref()))
}

/// What `search` was asked, in iCloud Mail's terms, and in words for the summary.
fn search_query(a: &SearchArgs, now_ms: i64) -> Result<(SearchQuery, String), CliError> {
    let given = |v: &Option<String>| {
        v.as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let mut q = SearchQuery {
        from: given(&a.from),
        to: given(&a.to),
        subject: given(&a.subject),
        exact: given(&a.exact),
        any: given(&a.any),
        none: given(&a.none),
        date: given(&a.date),
        since: a.since,
        before: a.before,
        folder: a.folder.map(|f| f.as_str().to_string()),
        attachment: a.attachment.map(AttachmentKind::kind),
        ..SearchQuery::words(a.query.join(" ").trim(), a.paging.want(a.limit as usize)? as u32)
    };
    if let Some(range) = &q.date {
        (q.since, q.before) = search::date_range(range, now_ms).ok_or_else(|| {
            usage(format!("--date {range} is not a date range"))
                .hint("one of last_7_days, last_30_days, last_90_days, or a year such as 2025")
        })?;
    }
    if q.words.is_empty() && !q.is_refined() {
        return Err(usage("nothing to search for").hint(
            "give words, or a refinement: --from, --to, --subject, --exact, --any, --none, --date, --in, --attachment",
        ));
    }
    let mut said = Vec::new();
    if !q.words.is_empty() {
        said.push(format!("\"{}\"", q.words));
    }
    for (label, value) in [
        ("from", &q.from),
        ("to", &q.to),
        ("subject", &q.subject),
        ("exactly", &q.exact),
        ("any of", &q.any),
        ("none of", &q.none),
    ] {
        if let Some(v) = value {
            said.push(format!("{label} \"{v}\""));
        }
    }
    match (&q.date, q.since, q.before) {
        (Some(range), ..) => said.push(format!("date {range}")),
        (None, since, before) => {
            said.extend(since.map(|t| format!("since {t}")));
            said.extend(before.map(|t| format!("before {t}")));
        }
    }
    said.extend(q.folder.as_ref().map(|f| format!("in {f}")));
    said.extend(q.attachment.map(|k| format!("attachment {}", k.as_str())));
    Ok((q, said.join(", ")))
}

pub fn search(ctx: &Ctx, a: &SearchArgs) -> Outcome {
    let (q, said) = search_query(a, now_ms())?;
    let found = ctx.mail.search(&q).map_err(failure)?;
    let page = a.paging.page(found.threads, a.limit as usize)?;
    let threads = page.items.clone();
    // What iCloud Mail could not do as asked is part of the answer, not a footnote to miss.
    let mut summary = if threads.is_empty() {
        format!("No matches (0) for {said}")
    } else if let Some(next) = &page.next {
        format!(
            "showing {} matching {said}; more available (--page-token {next})",
            plural(threads.len(), "thread")
        )
    } else {
        format!("{} matching {said}", plural(threads.len(), "thread"))
    };
    for note in &found.notes {
        summary.push_str(&format!("; {note}"));
    }
    let human = if threads.is_empty() {
        let mut s = format!("No matches (0) for {said}.");
        if !found.notes.is_empty() {
            s.push('\n');
            s.push_str(&found.notes.join("\n"));
        }
        s
    } else {
        let mut s = render::threads(&threads, true);
        if let Some(next) = &page.next {
            s.push_str(&format!(
                "\nShowing {} (more available; pass --page-token {next})",
                plural(threads.len(), "thread")
            ));
        }
        if !found.notes.is_empty() {
            s.push('\n');
            s.push_str(&found.notes.join("\n"));
        }
        s
    };
    sources::say(How::Listed, &threads);
    let ids = threads.iter().map(|t| t.id.clone()).collect();
    let mut r = Response::new(&threads, summary)
        .human(human)
        .ids(ids)
        .meta("query", &q.words);
    let refinements: serde_json::Map<String, Value> = q
        .refinements()
        .into_iter()
        .map(|(name, value)| (name.to_string(), json!(value)))
        .collect();
    if !refinements.is_empty() {
        r = r.meta("refinements", refinements);
    }
    if !found.notes.is_empty() {
        r = r.meta("notes", &found.notes);
    }
    Ok(page.meta(r))
}

/// `show`: a thread and its messages. Nothing is marked read.
pub fn show(ctx: &Ctx, id: &str, html: bool) -> Outcome {
    let mail = &ctx.mail;
    let detail = mail.thread(id).map_err(missing("thread", id, THREAD_HINT))?;
    let t = &detail.thread;
    sources::say(How::Read, [t]);
    let from = t.sender().unwrap_or_default();
    let summary = render::clean(&format!(
        "{} · {} · {}",
        t.subject,
        from,
        plural(detail.messages.len(), "message")
    ));
    let ids = detail.messages.iter().map(|m| m.id.clone()).collect();
    let mut data = serde_json::to_value(&detail).unwrap_or_default();
    if !html {
        // Keep the envelope small for agents; --html includes the original markup.
        for m in data["messages"].as_array_mut().into_iter().flatten() {
            if m["text"].as_str().is_none_or(|t| t.trim().is_empty())
                && let Some(h) = m["html"].as_str()
            {
                m["text"] = json!(html_to_text(h));
            }
            m["has_html"] = json!(!m["html"].is_null());
            m.as_object_mut().map(|o| o.remove("html"));
        }
    }
    Ok(Response::new(data, summary)
        .human(render::thread(&detail, html))
        .ids(ids))
}

/// `edit`: marks threads read or unread, and moves them between the Inbox and the Archive.
pub fn edit_threads(ctx: &Ctx, a: &EditArgs) -> Outcome {
    let mail = &ctx.mail;
    if !a.read && !a.unread && a.mailbox.is_none() {
        return Err(usage("nothing to change").hint("pass --read, --unread or --mailbox inbox|archive"));
    }
    let flag_verb = if a.read {
        Some("marked read")
    } else if a.unread {
        Some("marked unread")
    } else {
        None
    };
    let move_to = a.mailbox.map(|to| match to {
        MoveTo::Archive => ("archive", "archived"),
        MoveTo::Inbox => ("inbox", "moved to the Inbox"),
    });
    let verb = match (flag_verb, move_to) {
        (Some(f), Some((_, m))) => format!("{f} and {m}"),
        (Some(f), None) => f.to_string(),
        (None, Some((_, m))) => m.to_string(),
        (None, None) => unreachable!(),
    };
    let unread = if a.read {
        Some(false)
    } else if a.unread {
        Some(true)
    } else {
        None
    };
    let groups = mail
        .edit_threads(&a.ids, unread, move_to.map(|(folder, _)| folder))
        .map_err(failure)?;
    finish_batch(&a.ids, "thread", &verb, THREAD_HINT, groups)
}

/// `delete`: to iCloud Mail's Trash, where a thread can be restored for 30 days. Asks first at a terminal.
pub fn delete_threads(ctx: &Ctx, ids: &[String], yes: bool) -> Outcome {
    icloud_app::cli::confirm(
        ctx.mode,
        "icloud mail delete",
        yes,
        &format!("Move {} to the Trash?", plural(ids.len(), "thread")),
    )?;
    let groups = ctx.mail.delete_threads(ids);
    finish_batch(ids, "thread", "moved to the Trash", THREAD_HINT, groups)
}

fn finish_batch(
    ids: &[String],
    noun: &str,
    verb: &str,
    list_hint: &str,
    groups: Vec<(Vec<usize>, crate::error::Result<()>)>,
) -> Outcome {
    let mut outcomes: Vec<Option<Result<(), CliError>>> = (0..ids.len()).map(|_| None).collect();
    for (indices, res) in groups {
        match res {
            Ok(()) => {
                for idx in indices {
                    outcomes[idx] = Some(Ok(()));
                }
            }
            Err(e) if e.is_not_found() => {
                for idx in indices {
                    outcomes[idx] = Some(Err(not_found(format!("no {noun} {}", ids[idx])).hint(list_hint)));
                }
            }
            Err(e) => {
                let err = failure(e);
                for idx in indices {
                    outcomes[idx] = Some(Err(err.clone()));
                }
            }
        }
    }
    let mut done = Vec::new();
    let mut failed: Vec<(String, CliError)> = Vec::new();
    for (id, outcome) in ids.iter().zip(outcomes) {
        match outcome.unwrap_or(Ok(())) {
            Ok(()) => done.push(id.clone()),
            Err(err) => failed.push((id.clone(), err)),
        }
    }
    batch_response(done, failed, noun, verb)
}

/// [`finish_batch`], for per-item draft operations.
pub(crate) fn batch(
    ids: &[String],
    noun: &str,
    verb: &str,
    list_hint: &str,
    f: impl Fn(&str) -> crate::error::Result<()>,
) -> Outcome {
    let mut done = Vec::new();
    let mut failed: Vec<(String, CliError)> = Vec::new();
    for id in ids {
        match f(id) {
            Ok(()) => done.push(id.clone()),
            Err(e) => failed.push((id.clone(), missing(noun, id, list_hint)(e))),
        }
    }
    batch_response(done, failed, noun, verb)
}

fn batch_response(done: Vec<String>, mut failed: Vec<(String, CliError)>, noun: &str, verb: &str) -> Outcome {
    let summary = format!("{} {verb}", plural(done.len(), noun));
    if failed.is_empty() {
        return Ok(Response::new(json!({ "done": done, "failed": [] }), summary).ids(done));
    }
    if done.is_empty() {
        return Err(failed.remove(0).1);
    }
    let failures: Vec<Value> = failed
        .iter()
        .map(|(id, e)| json!({ "id": id, "error": { "code": e.code, "message": e.message } }))
        .collect();
    let human = format!(
        "{summary}, {} failed\n{}",
        failed.len(),
        failed
            .iter()
            .map(|(id, e)| format!("{id}: {}", e.message.replace('\n', "; ")))
            .collect::<Vec<_>>()
            .join("\n")
    );
    Ok(Response::new(
        json!({ "done": done, "failed": failures }),
        format!("{summary}, {} failed", failed.len()),
    )
    .human(human)
    .ids(done)
    .exit(1))
}

// ---------- sending ----------

fn read_stdin() -> Result<String, CliError> {
    let mut s = String::new();
    std::io::stdin()
        .read_to_string(&mut s)
        .map_err(|e| other(format!("could not read the message from stdin: {e}")))?;
    Ok(s)
}

fn edit(template: &str) -> Result<String, CliError> {
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    // The draft quotes private mail: a file of this process's own (mode 600), removed when it is read back.
    let io = |e: std::io::Error| other(format!("could not open the editor's file: {e}"));
    let mut file = icloud_session::temp::Builder::new()
        .prefix("icloud-mail-")
        .suffix(".txt")
        .tempfile()
        .map_err(io)?;
    file.write_all(template.as_bytes())
        .and_then(|()| file.flush())
        .map_err(io)?;
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(file.path())
        .status()
        .map_err(|e| other(format!("could not run {editor}: {e}")))?;
    let text = std::fs::read_to_string(file.path()).unwrap_or_default();
    if !status.success() {
        return Err(CliError::new(
            "cancelled",
            1,
            "editor exited with an error; nothing sent",
        ));
    }
    Ok(text)
}

/// Body from -m, --message-file, piped stdin, or $EDITOR where someone is at the terminal (in that order).
pub(crate) fn body(ctx: &Ctx, b: &BodyArgs, template: &str) -> Result<(String, bool), CliError> {
    let text = match (&b.message, &b.message_file) {
        (Some(m), _) if m == "-" => read_stdin()?,
        (Some(m), _) => return Ok((m.clone(), false)),
        (None, Some(p)) if p.as_os_str() == "-" => read_stdin()?,
        (None, Some(p)) => {
            std::fs::read_to_string(p).map_err(|e| other(format!("could not read {}: {e}", p.display())))?
        }
        (None, None) if !std::io::stdin().is_terminal() => read_stdin()?,
        (None, None) if output::interactive(ctx.mode) => return edit(template).map(|t| (t, true)),
        (None, None) => {
            return Err(
                usage("no message body").hint("pass -m <text>, --message-file <path>, or pipe the body on stdin")
            );
        }
    };
    Ok((text, false))
}

pub(crate) fn addresses(list: &[String]) -> Result<Vec<String>, CliError> {
    let out: Vec<String> = list.iter().flat_map(|s| split_addresses(s)).collect();
    for a in &out {
        if !bare_email(a).contains('@') {
            return Err(usage(format!("{a:?} is not an email address")));
        }
    }
    Ok(out)
}

/// The files to send, read before anything else so a wrong path fails early.
pub(crate) fn attachments(paths: &[PathBuf]) -> Result<Vec<OutgoingAttachment>, CliError> {
    let files: Vec<OutgoingAttachment> = paths
        .iter()
        .map(|p| OutgoingAttachment::from_path(p))
        .collect::<crate::error::Result<_>>()
        .map_err(failure)?;
    attach::check_limit(&files, attach::LIMIT).map_err(failure)?;
    Ok(files)
}

/// " with 2 attachments", or nothing.
pub(crate) fn with_attachments(n: usize) -> String {
    if n == 0 {
        String::new()
    } else {
        format!(" with {}", plural(n, "attachment"))
    }
}

fn send_or_preview(ctx: &Ctx, req: SendRequest, dry_run: bool, yes: bool) -> Outcome {
    let to_text = render::clean_line(&req.to.join(", "));
    let subject = render::clean_line(&req.subject);
    if !dry_run {
        icloud_app::cli::confirm(
            ctx.mode,
            "sending",
            yes,
            &format!(
                "Send \"{subject}\" to {to_text}{}?",
                with_attachments(req.attachments.len())
            ),
        )?;
    }
    if dry_run {
        let summary = format!(
            "Would send \"{subject}\" to {to_text}{} (dry run)",
            with_attachments(req.attachments.len())
        );
        let files: Vec<String> = req
            .attachments
            .iter()
            .map(|a| {
                format!(
                    "{} ({}, {})",
                    render::clean_line(&a.filename),
                    human_size(a.size() as i64),
                    render::clean_line(&a.mime_type)
                )
            })
            .collect();
        let human = format!(
            "From: {}\nTo: {to_text}{}{}\nSubject: {subject}{}\n\n{}\n\n{summary}",
            render::clean_line(req.from.as_deref().unwrap_or("(your first address)")),
            if req.cc.is_empty() {
                String::new()
            } else {
                format!("\nCc: {}", render::clean_line(&req.cc.join(", ")))
            },
            if req.bcc.is_empty() {
                String::new()
            } else {
                format!("\nBcc: {}", render::clean_line(&req.bcc.join(", ")))
            },
            if files.is_empty() {
                String::new()
            } else {
                format!("\nAttachments: {}", files.join(", "))
            },
            render::clean(req.text.trim_end())
        );
        // Files are listed by name, type and size rather than carried whole in the preview.
        let mut request = serde_json::to_value(&req).unwrap_or_default();
        if !req.attachments.is_empty() {
            request["attachments"] = req
                .attachments
                .iter()
                .map(|a| json!({ "filename": a.filename, "mime_type": a.mime_type, "size": a.size() }))
                .collect();
        }
        return Ok(Response::new(json!({ "dry_run": true, "request": request }), summary).human(human));
    }
    let resp = ctx.mail.send(&req).map_err(failure)?;
    let summary = format!(
        "Sent \"{subject}\" to {to_text}{}",
        with_attachments(req.attachments.len())
    );
    let ids = resp.thread_id.clone().into_iter().collect::<Vec<_>>();
    Ok(Response::new(&resp, summary).ids(ids))
}

pub fn compose(ctx: &Ctx, a: &ComposeArgs) -> Outcome {
    if let Some(path) = &a.draft_file {
        return send_draft_file(ctx, path, a.dry_run, a.yes, a.keep);
    }
    let to = addresses(&a.to)?;
    if to.is_empty() {
        return Err(usage("--to needs at least one address"));
    }
    let cc = addresses(&a.cc)?;
    let bcc = addresses(&a.bcc)?;
    let files = attachments(&a.attach)?;
    let (text, _) = body(ctx, &a.body, "")?;
    if text.trim().is_empty() {
        return Err(usage("the message body is empty; nothing sent"));
    }
    let req = SendRequest {
        from: a.from.clone(),
        to,
        cc,
        bcc,
        subject: a.subject.clone().unwrap_or_default(),
        text,
        reply_to_message_id: None,
        attachments: files,
    };
    send_or_preview(ctx, req, a.dry_run, a.yes)
}

fn send_draft_file(ctx: &Ctx, path: &Path, dry_run: bool, yes: bool, keep: bool) -> Outcome {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| CliError::new("io", 1, format!("could not read {}: {e}", path.display())))?;
    let draft = crate::mirror::parse_draft_file(&raw, path)?;
    if draft.body.trim().is_empty() {
        return Err(usage("the message body is empty; nothing sent"));
    }
    let to = addresses(&draft.to)?;
    let cc = addresses(&draft.cc)?;
    let bcc = addresses(&draft.bcc)?;
    let files = attachments(&draft.attach)?;

    let req = if let Some(thread_id) = &draft.reply_to {
        let detail = ctx
            .mail
            .thread(thread_id)
            .map_err(missing("thread", thread_id, THREAD_HINT))?;
        let identities = ctx.mail.identities().map_err(failure)?;
        let own: Vec<String> = identities.iter().map(|i| i.email.to_ascii_lowercase()).collect();
        if let Some(f) = draft.from.as_deref()
            && !own.contains(&bare_email(f))
        {
            return Err(
                usage(format!("{f} is not one of your iCloud Mail addresses")).hint("see `icloud mail address list`")
            );
        }
        let default_from = identities.first().map(|d| d.email.as_str());
        let (mut req, quoted) = build_reply(&detail, &own, default_from, draft.reply_all, draft.from.as_deref())?;
        if !to.is_empty() {
            req.to = to;
        }
        for addr in cc {
            let bare = bare_email(&addr);
            if !req.cc.iter().any(|existing| bare_email(existing) == bare) {
                req.cc.push(addr);
            }
        }
        req.bcc.extend(bcc);
        if let Some(subject) = draft.subject {
            req.subject = subject;
        }
        req.text = if draft.no_quote {
            draft.body
        } else {
            format!("{}{quoted}", draft.body.trim_end())
        };
        req.attachments = files;
        req
    } else {
        if to.is_empty() {
            return Err(usage("draft file needs at least one `to:` recipient"));
        }
        let subject = draft
            .subject
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| usage("draft file needs a `subject:`"))?;
        SendRequest {
            from: draft.from,
            to,
            cc,
            bcc,
            subject,
            text: draft.body,
            reply_to_message_id: None,
            attachments: files,
        }
    };

    let resp = send_or_preview(ctx, req, dry_run, yes)?;
    if !dry_run
        && !keep
        && let Err(e) = std::fs::remove_file(path)
    {
        icloud_app::cli::warning(&format!("sent, but could not delete {}: {e}", path.display()));
    }
    Ok(resp)
}

/// Builds a reply: recipients, From address, subject and quoted text.
pub fn build_reply(
    detail: &ThreadDetail,
    own: &[String],
    default_from: Option<&str>,
    all: bool,
    from_override: Option<&str>,
) -> Result<(SendRequest, String), CliError> {
    let latest = detail
        .reply_target()
        .ok_or_else(|| not_found("the thread has no messages"))?;
    let is_own = |e: &str| own.iter().any(|o| o.eq_ignore_ascii_case(e));

    let to: Vec<String> = latest.reply_recipients().iter().map(|a| a.formatted()).collect();
    let cc: Vec<String> = if all {
        let mut seen: Vec<String> = to.iter().map(|t| bare_email(t)).collect();
        latest
            .to
            .iter()
            .chain(&latest.cc)
            .filter(|a| {
                let e = a.email.to_ascii_lowercase();
                if is_own(&e) || seen.contains(&e) {
                    return false;
                }
                seen.push(e);
                true
            })
            .map(|a| a.formatted())
            .collect()
    } else {
        Vec::new()
    };
    let to_address = detail.thread.to_address.as_deref().filter(|t| is_own(t));
    let from = from_override.or(to_address).or(default_from).map(str::to_string);
    let quoted = quote(&latest.plain_text(), &latest.from.display(), latest.date);
    let req = SendRequest {
        from,
        to,
        cc,
        bcc: Vec::new(),
        subject: reply_subject(&latest.subject),
        text: String::new(),
        reply_to_message_id: Some(latest.id.clone()),
        attachments: Vec::new(),
    };
    Ok((req, quoted))
}

pub fn reply(ctx: &Ctx, a: &ReplyArgs) -> Outcome {
    let files = attachments(&a.attach)?;
    let wanted = ReplyTo {
        thread_id: &a.thread_id,
        all: a.all,
        from: a.from.as_deref(),
        no_quote: a.no_quote,
    };
    let mut req = reply_request(ctx, &wanted, &a.body, "the reply is empty; nothing sent")?;
    req.attachments = files;
    send_or_preview(ctx, req, a.dry_run, a.yes)
}

pub fn forward(ctx: &Ctx, a: &ForwardArgs) -> Outcome {
    let to = addresses(&a.to)?;
    if to.is_empty() {
        return Err(usage("--to needs at least one address"));
    }
    let cc = addresses(&a.cc)?;
    let bcc = addresses(&a.bcc)?;
    let mut files = attachments(&a.attach)?;
    let mut req = forward_request(ctx, &a.thread_id, a.from.as_deref(), &a.body, !a.no_attachments)?;
    req.to = to;
    req.cc = cc;
    req.bcc = bcc;
    req.attachments.append(&mut files);
    attach::check_limit(&req.attachments, attach::LIMIT).map_err(failure)?;
    send_or_preview(ctx, req, a.dry_run, a.yes)
}

/// "Fwd: " before a subject, unless it has it.
pub fn forward_subject(subject: &str) -> String {
    let s = subject.trim();
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("fwd:") || lower.starts_with("fw:") {
        s.to_string()
    } else {
        format!("Fwd: {s}")
    }
}

/// The forwarded message as it goes below the sender's text: its headers, then its text.
pub fn forwarded(m: &crate::types::Message) -> String {
    let list = |l: &[crate::types::Address]| l.iter().map(|a| a.formatted()).collect::<Vec<_>>().join(", ");
    let mut out = format!(
        "\n\n---------- Forwarded message ----------\nFrom: {}\nDate: {}\nSubject: {}\nTo: {}\n",
        m.from.formatted(),
        crate::text::long_time(m.date),
        m.subject,
        list(&m.to)
    );
    if !m.cc.is_empty() {
        out += &format!("Cc: {}\n", list(&m.cc));
    }
    out += "\n";
    out += m.plain_text().trim_end();
    out += "\n";
    out
}

/// A forward of a thread's latest message, unaddressed: subject, the text above the forwarded one, and (with
/// `files`) its attachments, each downloaded to be sent again.
pub(crate) fn forward_request(
    ctx: &Ctx,
    thread_id: &str,
    from: Option<&str>,
    text: &BodyArgs,
    files: bool,
) -> Result<SendRequest, CliError> {
    let mail: &Mail = &ctx.mail;
    let detail = mail
        .thread(thread_id)
        .map_err(missing("thread", thread_id, THREAD_HINT))?;
    let latest = detail
        .messages
        .last()
        .ok_or_else(|| not_found("the thread has no messages"))?;
    if let Some(f) = from {
        let own: Vec<String> = mail
            .identities()
            .map_err(failure)?
            .iter()
            .map(|i| i.email.to_ascii_lowercase())
            .collect();
        if !own.contains(&bare_email(f)) {
            return Err(
                usage(format!("{f} is not one of your iCloud Mail addresses")).hint("see `icloud mail address list`")
            );
        }
    }
    let block = forwarded(latest);
    let (note, edited) = body(ctx, text, &format!("\n{block}"))?;
    let text = if edited {
        note
    } else {
        format!("{}{block}", note.trim_end())
    };
    let mut attachments = Vec::new();
    if files {
        for a in latest.attachments.iter().filter(|a| !a.inline) {
            let d = mail.download_attachment(&a.id).map_err(failure)?;
            attachments.push(OutgoingAttachment {
                filename: attach::safe_filename(&a.filename),
                mime_type: if a.mime_type.is_empty() {
                    attach::mime_type(&a.filename).to_string()
                } else {
                    a.mime_type.clone()
                },
                content: d.bytes,
            });
        }
        attach::check_limit(&attachments, attach::LIMIT).map_err(failure)?;
    }
    Ok(SendRequest {
        from: from.map(str::to_string),
        to: Vec::new(),
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: forward_subject(&latest.subject),
        text,
        reply_to_message_id: None,
        attachments,
    })
}

/// What a reply answers and how: `reply`'s arguments, and `draft create --reply-to`'s.
pub(crate) struct ReplyTo<'a> {
    pub thread_id: &'a str,
    pub all: bool,
    pub from: Option<&'a str>,
    pub no_quote: bool,
}

/// A reply to a thread's latest incoming message, with its text: addressed, quoted and threaded.
pub(crate) fn reply_request(ctx: &Ctx, a: &ReplyTo, text: &BodyArgs, empty: &str) -> Result<SendRequest, CliError> {
    let mail: &Mail = &ctx.mail;
    let detail = mail
        .thread(a.thread_id)
        .map_err(missing("thread", a.thread_id, THREAD_HINT))?;
    let identities = mail.identities().map_err(failure)?;
    let own: Vec<String> = identities.iter().map(|i| i.email.to_ascii_lowercase()).collect();
    if let Some(f) = a.from
        && !own.contains(&bare_email(f))
    {
        return Err(
            usage(format!("{f} is not one of your iCloud Mail addresses")).hint("see `icloud mail address list`")
        );
    }
    let default_from = identities.first().map(|d| d.email.as_str());
    let (mut req, quoted) = build_reply(&detail, &own, default_from, a.all, a.from)?;
    let template = if a.no_quote {
        String::new()
    } else {
        format!("\n{quoted}")
    };
    let (text, edited) = body(ctx, text, &template)?;
    if text.trim().is_empty() || (edited && text.trim() == template.trim()) {
        return Err(usage(empty));
    }
    req.text = if edited || a.no_quote {
        text
    } else {
        format!("{}{quoted}", text.trim_end())
    };
    Ok(req)
}

/// `addresses`: what the account sends from, its usual one first.
pub fn own_addresses(ctx: &Ctx, limit: usize, paging: &Paging) -> Outcome {
    let page = paging.page(ctx.mail.identities().map_err(failure)?, limit)?;
    let own = &page.items;
    let human = own
        .iter()
        .map(|a| render::clean_line(&a.formatted()))
        .collect::<Vec<_>>()
        .join("\n");
    let ids = own.iter().map(|a| a.email.clone()).collect();
    Ok(page.meta(
        Response::new(own, plural(own.len(), "address").replace("addresss", "addresses"))
            .human(human)
            .ids(ids),
    ))
}

// ---------- files ----------

pub fn attachment(ctx: &Ctx, cmd: AttachmentCommand) -> Outcome {
    let mail = &ctx.mail;
    match cmd {
        AttachmentCommand::List {
            thread_id,
            limit,
            paging,
        } => {
            let detail = mail
                .thread(&thread_id)
                .map_err(missing("thread", &thread_id, THREAD_HINT))?;
            let atts: Vec<_> = detail
                .messages
                .iter()
                .flat_map(|m| m.attachments.iter().filter(|a| !a.inline).map(move |a| (m, a)))
                .collect();
            let page = paging.page(atts, limit)?;
            let atts = &page.items;
            let human = atts
                .iter()
                .map(|(_, a)| {
                    render::clean_line(&format!(
                        "{}  {}  {}  {}",
                        a.id,
                        a.filename,
                        a.mime_type,
                        human_size(a.size)
                    ))
                })
                .collect::<Vec<_>>()
                .join("\n");
            let ids = atts.iter().map(|(_, a)| a.id.clone()).collect::<Vec<_>>();
            let summary = render::clean(&format!(
                "{} in {}",
                plural(ids.len(), "attachment"),
                detail.thread.subject
            ));
            let data: Vec<_> = atts
                .iter()
                .map(|(m, a)| json!({ "message_id": m.id, "attachment": a }))
                .collect();
            Ok(page.meta(Response::new(data, summary).human(human).ids(ids)))
        }
        AttachmentCommand::Export { id, output } => {
            let dl = mail.download_attachment(&id).map_err(missing(
                "attachment",
                &id,
                "list them with `icloud mail attachment list <thread-id>`",
            ))?;
            let name = safe_attachment_name(dl.filename.as_deref(), &id);
            let size = dl.bytes.len();
            if output.as_deref().is_some_and(|p| p.as_os_str() == "-") {
                write_stdout(&dl.bytes)?;
                return Ok(Response::silent());
            }
            // A name chosen by the sender never replaces an existing file; an explicit -o path may.
            let path = match output {
                Some(p) if !is_dir_target(&p) => p,
                dir => unused_path(target_path(dir, &name)),
            };
            std::fs::write(&path, &dl.bytes).map_err(|e| other(format!("could not write {}: {e}", path.display())))?;
            let summary = format!("Saved {} ({})", path.display(), human_size(size as i64));
            Ok(Response::new(
                json!({ "id": id, "path": path, "size": size, "content_type": dl.content_type }),
                summary,
            )
            .ids(vec![id]))
        }
    }
}

fn write_stdout(bytes: &[u8]) -> Result<(), CliError> {
    let mut out = std::io::stdout().lock();
    out.write_all(bytes)
        .and_then(|()| out.flush())
        .map_err(|e| other(format!("could not write to stdout: {e}")))
}

/// The sender's filename, reduced to a plain, visible file name.
fn safe_attachment_name(filename: Option<&str>, id: &str) -> String {
    let mut base = filename
        .and_then(|n| Path::new(n).file_name())
        .map(|n| {
            n.to_string_lossy()
                .chars()
                .map(|c| if c.is_control() { '_' } else { c })
                .collect::<String>()
        })
        .map(|n| n.trim().trim_start_matches('.').to_string())
        .unwrap_or_default();
    while base.len() > 200 {
        base.pop();
    }
    if base.is_empty() {
        let mut fallback = format!("{id}.bin");
        if fallback.len() > 200 {
            let mut end = 200 - 4;
            while !id.is_char_boundary(end) {
                end -= 1;
            }
            fallback = format!("{}.bin", &id[..end]);
        }
        fallback
    } else {
        base
    }
}

/// `-o` names a directory to save into rather than a file.
fn is_dir_target(p: &Path) -> bool {
    p.is_dir() || p.to_string_lossy().ends_with('/')
}

fn target_path(output: Option<PathBuf>, name: &str) -> PathBuf {
    match output {
        Some(p) if is_dir_target(&p) => p.join(name),
        Some(p) => p,
        None => PathBuf::from(name),
    }
}

pub fn raw(ctx: &Ctx, a: &RawArgs) -> Outcome {
    let bytes = ctx.mail.raw_message(&a.id).map_err(missing(
        "raw message",
        &a.id,
        "message IDs (t…/m…) are in `icloud mail show <id> --json`",
    ))?;
    match &a.output {
        Some(p) if p.as_os_str() != "-" => {
            let path = target_path(Some(p.clone()), &format!("{}.eml", a.id.replace(['/', ':'], "_")));
            std::fs::write(&path, &bytes).map_err(|e| other(format!("could not write {}: {e}", path.display())))?;
            Ok(Response::new(
                json!({ "id": a.id, "path": path, "size": bytes.len() }),
                format!("Saved {}", path.display()),
            )
            .ids(vec![a.id.clone()]))
        }
        // Without -o, raw bytes go to a terminal only when asked for explicitly with `-o -`.
        None if std::io::stdout().is_terminal() => Err(usage(
            "raw mail is exactly what the sender wrote, escape sequences included, so it isn't printed to a terminal",
        )
        .hint(format!(
            "redirect it (`icloud mail export {id} > message.eml`), save it with `-o message.eml`, or force it with `-o -`",
            id = a.id
        ))),
        _ => {
            write_stdout(&bytes)?;
            Ok(Response::silent())
        }
    }
}

// ---------- open ----------

/// The Mail window's name: its package, and `icloud-mail-app`, its binary.
const WINDOW: &str = "icloud-mail";

/// `open [ID]`: the Mail window, at the thread or the draft when one is given, in this process's place. Without the
/// window (the icloud package alone), iCloud Mail on the web in the desktop's browser. The ID is held to its shape
/// and asked of nobody: the window says so when no thread or draft has it.
pub fn open(id: Option<&str>) -> Outcome {
    let target = id
        .map(|id| {
            Target::parse(id).ok_or_else(|| {
                usage(format!("{id} is not a thread's or a draft's ID"))
                    .hint("IDs are what `icloud mail list`, `search` and `draft list` print: t…, or draft:…")
            })
        })
        .transpose()?;
    if icloud_app::cli::window_installed(WINDOW) {
        // Returns only when the window could not be started.
        return Err(match id {
            Some(id) => icloud_app::cli::open_app_at(WINDOW, id),
            None => icloud_app::cli::open_app(WINDOW),
        });
    }
    icloud_app::cli::xdg_open(open::URL)?;
    let summary = match (&target, id) {
        (Some(Target::Thread(_)), Some(id)) => format!("Opened iCloud Mail in the browser for thread {id}"),
        (Some(Target::Draft(_)), Some(id)) => format!("Opened iCloud Mail in the browser for draft {id}"),
        _ => "Opened iCloud Mail in the browser".to_string(),
    };
    Ok(
        Response::new(json!({ "id": id, "url": open::URL, "opened": true }), summary)
            .ids(id.map(str::to_string).into_iter().collect()),
    )
}

// ---------- watch ----------

pub fn watch(ctx: &Ctx, a: &WatchArgs) -> Outcome {
    use std::time::{Duration, Instant};

    if !(1..=3600).contains(&a.interval) {
        return Err(usage(format!(
            "--interval must be 1 to 3600 seconds, not {}",
            a.interval
        )));
    }
    let thread_filter = a
        .thread
        .as_deref()
        .map(watch::ThreadFilter::parse)
        .transpose()
        .map_err(usage)?;
    let deadline = a
        .timeout
        .map(|d| {
            Instant::now()
                .checked_add(d)
                .ok_or_else(|| usage("--timeout is too large"))
        })
        .transpose()?;
    let fetch = |since: Option<i64>, before: Option<i64>, limit: u32| {
        ctx.mail.threads(&ThreadQuery {
            folder: "inbox".into(),
            since,
            before,
            limit,
            ..Default::default()
        })
    };
    // Start from the newest mail iCloud knows about, seeding the Inbox snapshot in the same request when `--since` is omitted.
    let (mut since, mut known) = match a.since {
        Some(s) => (s, None),
        None => {
            let top = fetch(None, None, watch::PAGE).map_err(failure)?;
            let newest = top.iter().map(|t| t.last_at).max().unwrap_or(0);
            (newest, Some(watch::snapshot_map(&top)))
        }
    };
    let machine = ctx.mode.is_machine();
    if !machine {
        eprintln!("Watching the Inbox (Ctrl+C to stop)…");
    }
    // Woken by iCloud's push for Mail; every --interval while there is none, and every 15 minutes besides.
    let interval = Duration::from_secs(a.interval);
    let mut waiter = Waiter::new(&[Topic::Mail], interval);
    let mut polls = 0u64;
    let mut failures = 0u32;
    let mut last_mirror: Option<Instant> = None;
    let maybe_refresh_mirror = |last_mirror: &mut Option<Instant>| {
        if icloud_session::mock_url().is_some() {
            return;
        }
        if last_mirror.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
            return;
        }
        if let Some(dir) = crate::mirror::default_dir().ok().filter(|d| d.is_dir()) {
            let mirrored = crate::mirror::kept_limit(&dir).and_then(|limit| {
                let args = crate::cli::SyncArgs {
                    dir: None,
                    mailbox: crate::cli::Folder::All,
                    limit,
                    follow: false,
                    interval: 30,
                    max_polls: None,
                    dry_run: false,
                };
                crate::mirror::sync(ctx, &args)
            });
            if let Err(e) = mirrored {
                icloud_app::cli::warning(&format!("the mail mirror was not refreshed: {}", e.message));
            }
            *last_mirror = Some(Instant::now());
        }
    };
    loop {
        let step = if polls == 0 && a.since.is_some() {
            watch::changes_since(since, fetch).map(|threads| (None, threads))
        } else {
            watch::page_and_changes_since(since, fetch).map(|(top, threads)| (Some(top), threads))
        };
        match step {
            Ok((top, threads)) => {
                failures = 0;
                let mut saw_change = polls == 0 || !threads.is_empty();
                for t in &threads {
                    since = since.max(t.last_at);
                    if thread_filter.as_ref().is_some_and(|f| !f.matches(&t.id)) {
                        continue;
                    }
                    let line = if machine {
                        output::compact(&watch::Line::of(t))
                    } else {
                        let from = t.sender().unwrap_or_default();
                        let line = format!(
                            "{}  {}  {}  ",
                            short_time(t.last_at),
                            render::truncate(&from, 24),
                            t.subject
                        );
                        format!("{}{}", render::clean_line(&line), render::dim(&render::clean(&t.id)))
                    };
                    let mut out = std::io::stdout().lock();
                    if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
                        // The reader went away.
                        return Ok(Response::silent());
                    }
                    if a.exit_on_first {
                        return Ok(Response::silent());
                    }
                }
                if !a.exit_on_first
                    && let Some(top) = top
                {
                    let full_page = top.len() == watch::PAGE as usize;
                    if let Some(prev) = &known {
                        let at = now_ms();
                        for id in watch::removed_ids(prev, &top, full_page) {
                            saw_change = true;
                            if thread_filter.as_ref().is_some_and(|f| !f.matches(&id)) {
                                continue;
                            }
                            let line = if machine {
                                output::compact(&watch::Deleted::of(id, at))
                            } else {
                                format!("{}  deleted  {}", short_time(at), render::dim(&render::clean(&id)))
                            };
                            let mut out = std::io::stdout().lock();
                            if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
                                return Ok(Response::silent());
                            }
                        }
                    }
                    known = Some(watch::snapshot_map(&top));
                }
                if saw_change {
                    maybe_refresh_mirror(&mut last_mirror);
                }
            }
            // Nothing a later look would mend by itself: signed out, or asked wrongly.
            Err(
                e @ (Error::Session(icloud_session::Error::SignInRequired) | Error::Usage(_) | Error::Unavailable(_)),
            ) => {
                return Err(failure(e));
            }
            Err(e) => {
                failures += 1;
                icloud_app::cli::warning(&format!("{e} (retrying)"));
            }
        }
        polls += 1;
        if a.max_polls.is_some_and(|m| polls >= m) || deadline.is_some_and(|d| Instant::now() >= d) {
            return Ok(Response::silent());
        }
        // A look that failed is tried again after --interval, then less often, push or not.
        let retry = (failures > 0).then(|| Instant::now() + interval * failures.clamp(1, 6));
        let wake = waiter.wait(watch::next_wake(retry, deadline));
        if watch::timed_out(Instant::now(), deadline, retry, wake) {
            return Ok(Response::silent());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Address, Message, ThreadSummary};

    #[test]
    fn attachment_names_are_plain_and_never_clobber() {
        assert_eq!(safe_attachment_name(Some(".bashrc"), "a1"), "bashrc");
        assert_eq!(safe_attachment_name(Some("../../etc/passwd"), "a1"), "passwd");
        assert_eq!(safe_attachment_name(Some(".."), "a1"), "a1.bin");
        assert_eq!(safe_attachment_name(None, "a1"), "a1.bin");
        assert_eq!(safe_attachment_name(Some("x\x1b]0;T\x07.pdf"), "a1"), "x_]0;T_.pdf");
        let tmp = icloud_session::temp::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("invoice.pdf"), "old").unwrap();
        assert_eq!(unused_path(dir.join("invoice.pdf")), dir.join("invoice (1).pdf"));
        assert_eq!(unused_path(dir.join("new.pdf")), dir.join("new.pdf"));
    }

    fn addr(name: &str, email: &str) -> Address {
        Address {
            name: Some(name.into()),
            email: email.into(),
        }
    }

    fn detail() -> ThreadDetail {
        ThreadDetail {
            thread: ThreadSummary {
                id: "t1".into(),
                to_address: Some("support@example.org".into()),
                ..Default::default()
            },
            messages: vec![
                Message {
                    id: "t1/m1".into(),
                    from: addr("Joe", "joe@example.net"),
                    to: vec![addr("", "support@example.org"), addr("Ops", "ops@example.net")],
                    cc: vec![addr("", "hi@example.com"), addr("Ann", "ann@example.net")],
                    subject: "Order".into(),
                    text: Some("Where is it?".into()),
                    ..Default::default()
                },
                Message {
                    id: "t1/m2".into(),
                    outgoing: true,
                    from: addr("", "support@example.org"),
                    ..Default::default()
                },
            ],
        }
    }

    #[test]
    fn reply_targets_latest_incoming_and_right_address() {
        let own = vec!["hi@example.com".to_string(), "support@example.org".to_string()];
        let (req, quoted) = build_reply(&detail(), &own, Some("hi@example.com"), false, None).unwrap();
        assert_eq!(req.from.as_deref(), Some("support@example.org"));
        assert_eq!(req.to, vec!["Joe <joe@example.net>"]);
        assert!(req.cc.is_empty());
        assert_eq!(req.subject, "Re: Order");
        assert_eq!(req.reply_to_message_id.as_deref(), Some("t1/m1"));
        assert!(quoted.contains("> Where is it?"));
    }

    #[test]
    fn reply_all_excludes_own_addresses() {
        let own = vec!["hi@example.com".to_string(), "support@example.org".to_string()];
        let (req, _) = build_reply(&detail(), &own, None, true, None).unwrap();
        assert_eq!(req.cc, vec!["Ops <ops@example.net>", "Ann <ann@example.net>"]);
    }

    #[test]
    fn reply_honours_reply_to_and_from_override() {
        let mut d = detail();
        d.messages[0].reply_to = vec![addr("", "replies@example.net")];
        let own = vec!["hi@example.com".to_string(), "support@example.org".to_string()];
        let (req, _) = build_reply(&d, &own, None, false, Some("hi@example.com")).unwrap();
        assert_eq!(req.to, vec!["replies@example.net"]);
        assert_eq!(req.from.as_deref(), Some("hi@example.com"));
    }

    #[test]
    fn target_paths() {
        assert_eq!(target_path(None, "a.pdf"), PathBuf::from("a.pdf"));
        assert_eq!(
            target_path(Some(PathBuf::from("out/")), "a.pdf"),
            PathBuf::from("out/a.pdf")
        );
        assert_eq!(
            target_path(Some(PathBuf::from("x.pdf")), "a.pdf"),
            PathBuf::from("x.pdf")
        );
    }

    #[test]
    fn a_search_names_what_it_was_asked() {
        let args = |from: Option<&str>, date: Option<&str>| SearchArgs {
            query: vec!["lake".into(), "photos".into()],
            from: from.map(str::to_string),
            to: None,
            subject: None,
            exact: None,
            any: None,
            none: None,
            date: date.map(str::to_string),
            since: None,
            before: None,
            folder: None,
            attachment: Some(AttachmentKind::Pdfs),
            limit: 25,
            paging: Paging::default(),
        };
        let (q, said) = search_query(&args(Some(" bob "), Some("last_7_days")), 1_800_000_000_000).unwrap();
        assert_eq!(said, "\"lake photos\", from \"bob\", date last_7_days, attachment pdfs");
        assert_eq!(q.since, Some(1_800_000_000_000 - 7 * 86_400_000));
        let e = search_query(&args(None, Some("yesterday")), 0).unwrap_err();
        assert_eq!(e.code, "usage");
    }
}
