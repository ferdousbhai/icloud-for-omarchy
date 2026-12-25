//! Drafts: a message written and kept, which nothing sends until `draft send` (or iCloud Mail's Send) is asked for.
//! A draft is a message of iCloud Mail's Drafts mailbox, so its other apps show it too. From cloudmail v0.9.0
//! `crates/cloudmail/src/drafts.rs`.

use icloud_session::output::Response;
use serde_json::json;

use crate::cli::{Ctx, DraftCommand, DraftCreateArgs, DraftEditArgs, Outcome, failure, usage};
use crate::mail::{
    ReplyTo, addresses, attachments, batch, body, forward_request, missing, reply_request,
    with_attachments as with_files,
};
use crate::render::{self, bold, clean, clean_line, dim, pad, plural, truncate};
use crate::sources::{self, How};
use crate::text::{format_addresses, human_size, long_time, short_time};
use crate::types::{Draft, DraftEdit, SendRequest};

const LIST_HINT: &str = "list drafts with `icloud mail draft list`";

pub fn draft(ctx: &Ctx, cmd: DraftCommand) -> Outcome {
    match cmd {
        DraftCommand::Add(a) => create(ctx, &a),
        DraftCommand::List { limit, paging } => list(ctx, limit, &paging),
        DraftCommand::Show { id } => show(ctx, &id),
        DraftCommand::Edit(a) => edit(ctx, &a),
        DraftCommand::Send { id, yes, dry_run } => send(ctx, &id, yes, dry_run),
        DraftCommand::Delete { ids, yes, dry_run: _ } => delete(ctx, &ids, yes),
    }
}

/// Whom a draft is to, for a summary: "to Ann, bo@example.com", falling back to Cc/Bcc, or nobody yet.
fn to_text(d: &Draft) -> String {
    let join = |list: &[crate::types::Address]| list.iter().map(|a| a.display()).collect::<Vec<_>>().join(", ");
    if !d.to.is_empty() {
        format!("to {}", join(&d.to))
    } else if !d.cc.is_empty() {
        format!("cc {}", join(&d.cc))
    } else if !d.bcc.is_empty() {
        format!("bcc {}", join(&d.bcc))
    } else {
        "no recipient yet".into()
    }
}

fn create(ctx: &Ctx, a: &DraftCreateArgs) -> Outcome {
    let files = attachments(&a.attach)?;
    let to = addresses(&a.to)?;
    let cc = addresses(&a.cc)?;
    let bcc = addresses(&a.bcc)?;
    let mail = &ctx.mail;
    let mut req = match (&a.reply_to, &a.forward) {
        (None, Some(thread_id)) => {
            let mut req = forward_request(ctx, thread_id, a.from.as_deref(), &a.body, true)?;
            req.to = to;
            req.cc = cc;
            req.bcc = bcc;
            if let Some(subject) = &a.subject {
                req.subject = subject.clone();
            }
            req
        }
        _ => match &a.reply_to {
            Some(thread_id) => {
                let wanted = ReplyTo {
                    thread_id,
                    all: a.all,
                    from: a.from.as_deref(),
                    no_quote: a.no_quote,
                };
                let mut req = reply_request(ctx, &wanted, &a.body, "the reply is empty; nothing saved")?;
                // A reply is addressed by what it answers; anyone named is added, and a subject replaces its own.
                if !to.is_empty() {
                    req.to = to;
                }
                req.cc.extend(cc);
                req.bcc.extend(bcc);
                if let Some(subject) = &a.subject {
                    req.subject = subject.clone();
                }
                req
            }
            None => {
                let (text, _) = body(ctx, &a.body, "")?;
                if text.trim().is_empty() {
                    return Err(usage("the message body is empty; nothing saved"));
                }
                SendRequest {
                    from: a.from.clone(),
                    to,
                    cc,
                    bcc,
                    subject: a.subject.clone().unwrap_or_default(),
                    text,
                    reply_to_message_id: None,
                    attachments: Vec::new(),
                }
            }
        },
    };
    req.attachments.extend(files);
    crate::attach::check_limit(&req.attachments, crate::attach::LIMIT).map_err(failure)?;
    let n = req.attachments.len();
    let saved = mail.create_draft(&req).map_err(failure)?;
    let summary = clean_line(&format!(
        "Draft saved, not sent: \"{}\" {}{} ({})",
        saved.subject,
        to_text(&saved),
        with_files(n),
        saved.id
    ));
    Ok(Response::new(&saved, summary)
        .human(show_human(&saved))
        .ids(vec![saved.id.clone()]))
}

fn list(ctx: &Ctx, limit: usize, paging: &icloud_app::page::Paging) -> Outcome {
    let want = paging.want(limit)?;
    let page = paging.page(ctx.mail.drafts_upto(Some(want)).map_err(failure)?, limit)?;
    let drafts = &page.items;
    sources::say_drafts(How::Listed, drafts);
    let rows: Vec<_> = drafts.iter().map(Draft::summary).collect();
    // A listing gives each draft's first words (iCloud Mail lists no more); `draft show` reads one whole.
    let data: Vec<serde_json::Value> = drafts
        .iter()
        .zip(&rows)
        .map(|(d, row)| {
            let mut v = serde_json::to_value(d).unwrap_or_default();
            if let Some(o) = v.as_object_mut() {
                o.remove("text");
                o.insert("snippet".into(), json!(row.snippet));
            }
            v
        })
        .collect();
    let id_w = drafts.iter().map(|d| d.id.chars().count()).max().unwrap_or(0);
    let subject_w = render::width().saturating_sub(id_w + 22 + 10 + 6).max(20);
    let mut human = if drafts.is_empty() {
        "No drafts (0).".to_string()
    } else {
        drafts
            .iter()
            .map(|d| {
                let to = if d.to_line().is_empty() {
                    "(no recipient)".to_string()
                } else {
                    d.to_line()
                };
                let mut subject = clean_line(&d.subject);
                if !d.attachments.is_empty() {
                    subject.push_str(" 📎");
                }
                format!(
                    "  {} {} {} {}",
                    dim(&pad(&d.id, id_w)),
                    pad(&truncate(&clean_line(&to), 22), 22),
                    pad(&truncate(&subject, subject_w), subject_w),
                    dim(&short_time(d.updated_at)),
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let summary = if let Some(next) = &page.next {
        human.push_str(&format!(
            "\nShowing {} (more available; pass --page-token {next})",
            plural(drafts.len(), "draft")
        ));
        format!(
            "showing {} (more available; --page-token {next})",
            plural(drafts.len(), "draft")
        )
    } else {
        plural(drafts.len(), "draft")
    };
    Ok(page.meta(
        Response::new(&data, summary)
            .human(human)
            .ids(drafts.iter().map(|d| d.id.clone()).collect()),
    ))
}

fn show(ctx: &Ctx, id: &str) -> Outcome {
    let d = ctx.mail.draft(id).map_err(missing("draft", id, LIST_HINT))?;
    sources::say_drafts(How::Read, std::slice::from_ref(&d));
    let summary = clean_line(&format!(
        "Draft \"{}\" {}{}, not sent",
        d.subject,
        to_text(&d),
        with_files(d.attachments.len())
    ));
    Ok(Response::new(&d, summary).human(show_human(&d)).ids(vec![d.id.clone()]))
}

fn show_human(d: &Draft) -> String {
    let subject = if d.subject.trim().is_empty() {
        "(no subject)"
    } else {
        d.subject.as_str()
    };
    let mut head = vec![d.id.clone(), "draft".into()];
    if d.updated_at > 0 {
        head.push(format!("saved {}", long_time(d.updated_at)));
    }
    let mut out = format!(
        "{}\n{}\n",
        bold(&clean_line(subject)),
        dim(&clean_line(&head.join(" · ")))
    );
    let mut field = |name: &str, value: String| {
        if !value.is_empty() {
            out.push_str(&format!("\n{} {}", dim(&format!("{name}:")), clean_line(&value)));
        }
    };
    field("From", d.from.clone());
    field("To", format_addresses(&d.to));
    field("Cc", format_addresses(&d.cc));
    field("Bcc", format_addresses(&d.bcc));
    field("Reply in", d.thread_id.clone().unwrap_or_default());
    out.push_str(&format!("\n\n{}", clean(d.text.trim_end())));
    if !d.attachments.is_empty() {
        out.push('\n');
        for a in &d.attachments {
            out.push_str(&format!(
                "\n📎 {} ({}, {}) {}",
                clean_line(&a.filename),
                clean_line(&a.mime_type),
                human_size(a.size),
                dim(&clean_line(&a.id))
            ));
        }
    }
    out
}

fn edit(ctx: &Ctx, a: &DraftEditArgs) -> Outcome {
    let files = attachments(&a.attach)?;
    let mail = &ctx.mail;
    // Only a body that was named replaces the text: stdin is read for `-m -` alone.
    let text = if a.body.message.is_some() || a.body.message_file.is_some() {
        let (text, _) = body(ctx, &a.body, "")?;
        if text.trim().is_empty() {
            return Err(
                usage("the new text is empty; nothing changed").hint("to drop the draft, `icloud mail draft delete`")
            );
        }
        Some(text)
    } else {
        None
    };
    let keep = if a.detach.is_empty() {
        None
    } else {
        let now = mail.draft(&a.id).map_err(missing("draft", &a.id, LIST_HINT))?;
        if let Some(name) = a
            .detach
            .iter()
            .find(|n| !now.attachments.iter().any(|f| &f.filename == *n))
        {
            let has: Vec<&str> = now.attachments.iter().map(|f| f.filename.as_str()).collect();
            return Err(
                usage(format!("the draft has no file named {name}")).hint(if has.is_empty() {
                    "it has no files that `icloud mail draft show` lists".to_string()
                } else {
                    format!("it has: {}", has.join(", "))
                }),
            );
        }
        Some(
            now.attachments
                .iter()
                .filter(|f| !a.detach.contains(&f.filename))
                .map(|f| f.id.clone())
                .collect(),
        )
    };
    let change = DraftEdit {
        from: a.from.clone(),
        to: a.to.as_deref().map(addresses).transpose()?,
        cc: a.cc.as_deref().map(addresses).transpose()?,
        bcc: a.bcc.as_deref().map(addresses).transpose()?,
        subject: a.subject.clone(),
        text,
        keep,
        add: files,
    };
    if change.is_empty() {
        return Err(usage("nothing to change").hint(
            "name what changes: --to, --cc, --bcc, --from, --subject, -m <text>, --attach <file>, --detach <name>",
        ));
    }
    let saved = mail
        .update_draft(&a.id, &change)
        .map_err(missing("draft", &a.id, LIST_HINT))?;
    let mut summary = clean_line(&format!(
        "Draft changed, not sent: \"{}\" {} ({})",
        saved.subject,
        to_text(&saved),
        saved.id
    ));
    if saved.id != a.id {
        // iCloud Mail saves a changed draft as a new message.
        summary.push_str(&format!("; its ID was {}", a.id));
    }
    Ok(Response::new(&saved, summary)
        .human(show_human(&saved))
        .ids(vec![saved.id.clone()]))
}

fn send(ctx: &Ctx, id: &str, yes: bool, dry_run: bool) -> Outcome {
    let mail = &ctx.mail;
    let draft = mail.draft(id).map_err(missing("draft", id, LIST_HINT))?;
    if draft.recipients().next().is_none() {
        return Err(usage(format!("draft {id} has no recipient yet"))
            .hint(format!("add one: `icloud mail draft edit {id} --to <email>`")));
    }
    if dry_run {
        let summary = clean_line(&format!(
            "Would send draft \"{}\" {}{} (dry run)",
            draft.subject,
            to_text(&draft),
            with_files(draft.attachments.len())
        ));
        return Ok(Response::new(json!({ "dry_run": true, "draft": draft }), summary)
            .human(show_human(&draft))
            .ids(vec![id.to_string()]));
    }
    icloud_app::cli::confirm(
        ctx.mode,
        "sending",
        yes,
        &clean_line(&format!("Send draft \"{}\" {}?", draft.subject, to_text(&draft))),
    )?;
    let mut resp = mail.send_draft(id).map_err(missing("draft", id, LIST_HINT))?;
    if resp.thread_id.is_none() {
        resp.thread_id = draft.thread_id.clone();
    }
    let ids = resp.thread_id.clone().into_iter().collect::<Vec<_>>();
    Ok(Response::new(&resp, format!("Sent draft {id}")).ids(ids))
}

fn delete(ctx: &Ctx, ids: &[String], yes: bool) -> Outcome {
    icloud_app::cli::confirm(
        ctx.mode,
        "icloud mail draft delete",
        yes,
        &format!("Delete {}?", plural(ids.len(), "draft")),
    )?;
    batch(ids, "draft", "deleted", LIST_HINT, |id| ctx.mail.delete_draft(id))
}
