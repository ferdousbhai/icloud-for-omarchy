//! Times, addresses and text as the commands show them. From cloudmail v0.9.0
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
    let zone = local_zone();
    let now = ZonedDateTime::now().with_time_zone(zone.clone());
    short_time_at(ms, &now, &zone)
}

/// [`short_time`] reusing an already-fetched `now` and `zone` across a list rebuild.
pub fn short_time_at(ms: i64, now: &ZonedDateTime, zone: &TimeZone) -> String {
    let Ok(ts) = Timestamp::from_millisecond(ms) else {
        return String::new();
    };
    let t = ts.to_zoned_datetime(zone.clone());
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
    if max == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(max.min(text.len()));
    let mut count = 0usize;
    for line in text.lines().map(str::trim) {
        if line == "--" || (line.starts_with("On ") && line.ends_with("wrote:")) {
            break;
        }
        if line.starts_with('>') {
            continue;
        }
        for word in line.split_whitespace() {
            if count > 0 {
                if count >= max {
                    return out;
                }
                out.push(' ');
                count += 1;
            }
            for ch in word.chars() {
                if count >= max {
                    return out;
                }
                out.push(ch);
                count += 1;
            }
        }
    }
    out
}

/// Decodes the six basic HTML entities in one pass (with `&amp;` handled at the
/// same position so `&amp;lt;` becomes `&lt;`, never `<`).
fn decode_entities(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains('&') {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut last = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            let tail = &bytes[i..];
            let decoded = if tail.starts_with(b"&nbsp;") {
                Some((' ', 6))
            } else if tail.starts_with(b"&lt;") {
                Some(('<', 4))
            } else if tail.starts_with(b"&gt;") {
                Some(('>', 4))
            } else if tail.starts_with(b"&quot;") {
                Some(('"', 6))
            } else if tail.starts_with(b"&#39;") {
                Some(('\'', 5))
            } else if tail.starts_with(b"&amp;") {
                Some(('&', 5))
            } else {
                None
            };
            if let Some((ch, len)) = decoded {
                out.push_str(&s[last..i]);
                out.push(ch);
                i += len;
                last = i;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&s[last..]);
    std::borrow::Cow::Owned(out)
}

/// Very small HTML → text for quoting HTML-only mails.
pub fn html_to_text(html: &str) -> String {
    let mut raw = String::with_capacity(html.len() / 2);
    let mut skip = false;
    let mut pos = 0usize;
    let mut name_buf = [0u8; 8];
    while pos < html.len() {
        let Some(rel_lt) = html[pos..].find('<') else {
            if !skip {
                raw.push_str(&html[pos..]);
            }
            break;
        };
        if !skip && rel_lt > 0 {
            raw.push_str(&html[pos..pos + rel_lt]);
        }
        let tag_start = pos + rel_lt + 1;
        let Some(rel_gt) = html[tag_start..].find('>') else {
            // Unclosed `<` runs to end of input inside tag state.
            break;
        };
        let tag = html[tag_start..tag_start + rel_gt].trim_start();
        let closing = tag.starts_with('/');
        let after_slash = tag.trim_start_matches('/');
        let mut name_len = 0usize;
        let mut overflow = false;
        for &b in after_slash.as_bytes() {
            if b.is_ascii_alphanumeric() {
                if name_len < name_buf.len() {
                    name_buf[name_len] = b.to_ascii_lowercase();
                    name_len += 1;
                } else {
                    overflow = true;
                    break;
                }
            } else {
                break;
            }
        }
        if !overflow {
            let name = &name_buf[..name_len];
            if matches!(name, b"style" | b"script" | b"head") {
                skip = !closing;
            }
            if matches!(
                name,
                b"br" | b"p" | b"div" | b"tr" | b"li" | b"h1" | b"h2" | b"h3" | b"table"
            ) {
                raw.push('\n');
            }
        }
        pos = tag_start + rel_gt + 1;
    }
    let decoded = decode_entities(&raw);
    let mut out = String::with_capacity(decoded.len());
    let mut prev_blank = false;
    let mut first = true;
    for line in decoded.lines() {
        let trimmed = line.trim_end();
        let blank = trimmed.trim().is_empty();
        if blank && prev_blank {
            continue;
        }
        if !first {
            out.push('\n');
        }
        first = false;
        out.push_str(trimmed);
        prev_blank = blank;
    }
    let final_trimmed = out.trim();
    if final_trimmed.len() == out.len() {
        out
    } else {
        final_trimmed.to_string()
    }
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
        assert_eq!(
            html_to_text("<HEAD><title>skip</title></HEAD><DIV>A&nbsp;B &am<b>p; &#39;q&#39;</DIV><unclosed"),
            "A B & 'q'"
        );
    }

    #[test]
    fn unused_path_skips_dangling_symlinks() {
        let dir = icloud_session::temp::tempdir().unwrap();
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
