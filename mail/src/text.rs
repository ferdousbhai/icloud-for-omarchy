//! Times, addresses and text as the commands show them. From cloud-mail v0.9.0
//! `crates/cloudmail-api/src/text.rs`.

use std::path::PathBuf;

use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};

use crate::types::Address;

/// This computer's time zone; UTC where it has none set.
pub fn local_zone() -> TimeZone {
    TimeZone::try_system().unwrap_or(TimeZone::UTC)
}

fn local(ms: i64) -> Option<ZonedDateTime> {
    Timestamp::from_millisecond(ms)
        .ok()
        .map(|t| t.to_zoned_datetime(local_zone()))
}

pub fn now_ms() -> i64 {
    Timestamp::now().as_millisecond()
}

pub fn short_time(ms: i64) -> String {
    let Some(t) = local(ms) else {
        return String::new();
    };
    let now = ZonedDateTime::now().with_time_zone(local_zone());
    let age_s = now.timestamp().as_second() - t.timestamp().as_second();
    if t.date() == now.date() {
        t.strftime("%H:%M").to_string()
    } else if (0..6 * 86_400).contains(&age_s) {
        t.strftime("%a").to_string()
    } else if t.year() == now.year() {
        t.strftime("%b %-d").to_string()
    } else {
        t.strftime("%Y-%m-%d").to_string()
    }
}

pub fn long_time(ms: i64) -> String {
    local(ms)
        .map(|t| t.strftime("%a, %b %-d %Y at %H:%M").to_string())
        .unwrap_or_default()
}

/// Splits "a@example.org, Last, First <c@d.com>" into addresses, keeping commas that
/// belong to display names.
pub fn split_addresses(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut in_angle = false;
    for ch in input.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            '<' => in_angle = true,
            '>' => in_angle = false,
            ',' | ';' if !in_quotes && !in_angle && current.contains('@') => {
                out.push(current.trim().to_string());
                current.clear();
                continue;
            }
            _ => {}
        }
        current.push(ch);
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }
    out
}

/// "Name <email>, other@example.net" for an address field.
pub fn format_addresses(list: &[Address]) -> String {
    list.iter().map(Address::formatted).collect::<Vec<_>>().join(", ")
}

pub fn reply_subject(subject: &str) -> String {
    let s = subject.trim();
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("re:") || lower.starts_with("re :") {
        s.to_string()
    } else {
        format!("Re: {s}")
    }
}

pub fn quote(text: &str, who: &str, date_ms: i64) -> String {
    let mut out = format!("\n\nOn {}, {who} wrote:\n", long_time(date_ms));
    for line in text.trim_end().lines() {
        let sep = if line.is_empty() || line.starts_with('>') {
            ""
        } else {
            " "
        };
        out.push_str(&format!(">{sep}{line}\n"));
    }
    out
}

/// The first words of a message's own text: what it quotes, and a signature, left out.
pub fn snippet(text: &str, max: usize) -> String {
    let mut words: Vec<&str> = Vec::new();
    for line in text.lines().map(str::trim) {
        if line == "--" || (line.starts_with("On ") && line.ends_with("wrote:")) {
            break;
        }
        if !line.starts_with('>') {
            words.extend(line.split_whitespace());
        }
    }
    words.join(" ").chars().take(max).collect()
}

/// Very small HTML → text for quoting HTML-only mails.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    let mut tag = String::new();
    let mut skip = false;
    for ch in html.chars() {
        if in_tag {
            if ch == '>' {
                in_tag = false;
                let t = tag.trim().to_ascii_lowercase();
                let name: String = t
                    .trim_start_matches('/')
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect();
                if matches!(name.as_str(), "style" | "script" | "head") {
                    skip = !t.starts_with('/');
                }
                if matches!(
                    name.as_str(),
                    "br" | "p" | "div" | "tr" | "li" | "h1" | "h2" | "h3" | "table"
                ) {
                    out.push('\n');
                }
                tag.clear();
            } else {
                tag.push(ch);
            }
        } else if ch == '<' {
            in_tag = true;
        } else if !skip {
            out.push(ch);
        }
    }
    let out = out
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    let mut lines: Vec<&str> = out.lines().map(str::trim_end).collect();
    lines.dedup_by(|a, b| a.trim().is_empty() && b.trim().is_empty());
    lines.join("\n").trim().to_string()
}

pub fn human_size(bytes: i64) -> String {
    let b = bytes as f64;
    if b >= 1024.0 * 1024.0 {
        format!("{:.1} MB", b / 1024.0 / 1024.0)
    } else if b >= 1024.0 {
        format!("{:.0} KB", b / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// `path`, or `name (1).ext`, `name (2).ext`, … when something is already there
/// (including a dangling symlink).
pub fn unused_path(path: PathBuf) -> PathBuf {
    let taken = |p: &std::path::Path| p.symlink_metadata().is_ok();
    if !taken(&path) {
        return path;
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (1..)
        .map(|i| path.with_file_name(format!("{stem} ({i}){ext}")))
        .find(|p| !taken(p))
        .expect("an unused name exists")
}

/// Lowercased bare address from "Name <a@example.org>" or "a@example.org".
pub fn bare_email(addr: &str) -> String {
    let a = addr.trim();
    let inner = match (a.rfind('<'), a.rfind('>')) {
        (Some(l), Some(r)) if l < r => &a[l + 1..r],
        _ => a,
    };
    inner.trim().trim_matches('"').to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snippet_is_a_messages_own_first_words() {
        assert_eq!(
            snippet("Thursday  works.\nSee you.\n\nOn Mon, Ann wrote:\n> When?\n", 200),
            "Thursday works. See you."
        );
        assert_eq!(snippet("> quoted\nmine\n--\nSam", 200), "mine");
        assert_eq!(snippet("ærø øst", 3), "ærø");
    }

    #[test]
    fn splits_addresses() {
        assert_eq!(
            split_addresses("a@example.org, \"Last, First\" <c@d.com>; e@f.com"),
            vec!["a@example.org", "\"Last, First\" <c@d.com>", "e@f.com"]
        );
        assert_eq!(split_addresses("Last, First <c@d.com>"), vec!["Last, First <c@d.com>"]);
    }

    #[test]
    fn reply_subjects() {
        assert_eq!(reply_subject("Hi"), "Re: Hi");
        assert_eq!(reply_subject("RE: Hi"), "RE: Hi");
    }

    #[test]
    fn bare_emails() {
        assert_eq!(bare_email("Jane <Jane@Example.NET>"), "jane@example.net");
        assert_eq!(bare_email(" a@b.c "), "a@b.c");
    }

    #[test]
    fn html_text() {
        assert_eq!(
            html_to_text("<style>x{}</style><p>Hi &amp; bye &amp;lt;tag&amp;gt;</p><p>2</p>"),
            "Hi & bye &lt;tag&gt;\n\n2"
        );
    }

    #[test]
    fn unused_path_skips_dangling_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("report.pdf");
        std::os::unix::fs::symlink(dir.path().join("missing"), &link).unwrap();
        assert_eq!(unused_path(link), dir.path().join("report (1).pdf"));
    }

    #[test]
    fn quotes() {
        let q = quote("one\n\n> two", "Jane", 0);
        assert!(q.ends_with("> one\n>\n>> two\n"), "{q}");
    }
}
