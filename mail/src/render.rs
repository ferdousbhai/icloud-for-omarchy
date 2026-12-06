//! Human-readable rendering for terminals. From cloud-mail v0.9.0 `crates/cloudmail/src/render.rs`
//! (and the styling of its `output.rs`).

use std::io::IsTerminal;

use crate::text::{format_addresses, human_size, long_time, short_time};
use crate::types::{ThreadDetail, ThreadSummary};

fn style(code: &str, s: &str) -> String {
    if std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none() {
        format!("\x1b[{code}m{s}\x1b[0m")
    } else {
        s.to_string()
    }
}

pub fn dim(s: &str) -> String {
    style("2", s)
}

pub fn bold(s: &str) -> String {
    style("1", s)
}

/// "1 thread", "2 threads".
pub fn plural(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

pub fn width() -> usize {
    std::env::var("COLUMNS")
        .ok()
        .and_then(|c| c.parse().ok())
        .unwrap_or(100)
        .clamp(60, 200)
}

pub fn truncate(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max {
        return s;
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub fn pad(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n >= w {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(w - n))
    }
}

/// Server data made safe for a terminal: control characters (escape sequences that could move
/// the cursor, rewrite earlier lines such as the sender warning, set the clipboard or title)
/// become `?`. Newlines and tabs stay.
pub fn clean(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' {
                '?'
            } else {
                c
            }
        })
        .collect()
}

/// `clean` for one-line fields, where a newline would also break the layout.
pub fn clean_line(s: &str) -> String {
    clean(s).replace(['\n', '\t'], " ")
}

pub fn threads(list: &[ThreadSummary], show_folder: bool) -> String {
    let w = width();
    let id_w = list.iter().map(|t| t.id.chars().count()).max().unwrap_or(0);
    let from_w = 22;
    let when_w = 10;
    let folder_w = if show_folder { 10 } else { 0 };
    let subject_w = w.saturating_sub(id_w + from_w + when_w + folder_w + 8).max(20);
    list.iter()
        .map(|t| {
            let mark = if t.unread { "●" } else { " " };
            let from = clean_line(&t.sender().unwrap_or_default());
            let mut subject = clean_line(&t.subject);
            if t.has_attachments {
                subject.push_str(" 📎");
            }
            if t.message_count > 1 {
                subject.push_str(&format!(" ({})", t.message_count));
            }
            let folder = if show_folder {
                pad(&clean_line(&t.folder), folder_w)
            } else {
                String::new()
            };
            let line = format!(
                "{mark} {} {folder}{} {} {}",
                dim(&pad(&t.id, id_w)),
                pad(&truncate(&from, from_w), from_w),
                pad(&truncate(&subject, subject_w), subject_w),
                dim(&short_time(t.last_at)),
            );
            if t.unread { bold(&line) } else { line }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn thread(detail: &ThreadDetail, html: bool) -> String {
    let t = &detail.thread;
    let mut out = format!(
        "{}\n{}",
        bold(&clean_line(&t.subject)),
        dim(&clean_line(
            &[t.id.as_str(), t.folder.as_str(), t.to_address.as_deref().unwrap_or("")]
                .iter()
                .filter(|s| !s.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join(" · ")
        ))
    );
    for m in &detail.messages {
        out.push_str(&format!("\n\n{}\n", dim(&"─".repeat(width().min(80)))));
        out.push_str(&format!(
            "{} <{}>{}\n",
            bold(&clean_line(&m.from.display())),
            clean_line(&m.from.email),
            if m.outgoing { dim("  (sent)") } else { String::new() }
        ));
        out.push_str(&dim(&clean_line(&format!("to {}", format_addresses(&m.to)))));
        if !m.cc.is_empty() {
            out.push_str(&dim(&clean_line(&format!(" · cc {}", format_addresses(&m.cc)))));
        }
        out.push('\n');
        out.push_str(&dim(&clean_line(&format!("{} · {}", long_time(m.date), m.id))));
        out.push_str("\n\n");
        let body = if html {
            m.html.clone().or_else(|| m.text.clone()).unwrap_or_default()
        } else {
            m.plain_text()
        };
        out.push_str(&clean(body.trim_end()));
        let atts: Vec<_> = m.attachments.iter().filter(|a| !a.inline).collect();
        if !atts.is_empty() {
            out.push('\n');
            for a in atts {
                out.push_str(&format!(
                    "\n📎 {} ({}, {}) {}",
                    clean_line(&a.filename),
                    clean_line(&a.mime_type),
                    human_size(a.size),
                    dim(&clean_line(&a.id))
                ));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_escapes_from_mail_are_neutralised() {
        let evil = "hi\x1b[2A\x1b[2K\x1b]52;c;cGF5bG9hZA==\x07\u{9b}31m\nnext\tline";
        let out = clean(evil);
        assert!(
            !out.chars().any(|c| c.is_control() && c != '\n' && c != '\t'),
            "{out:?}"
        );
        assert!(out.contains("\nnext\tline"));
        assert!(!clean_line(evil).contains('\n'));
    }

    #[test]
    fn truncates() {
        assert_eq!(truncate("hello   world", 20), "hello world");
        assert_eq!(truncate("abcdefghij", 5), "abcd…");
    }
}
