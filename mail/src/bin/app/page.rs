//! The page the reading pane's web view shows for a conversation: Cloudmail 0.9.0's (`crates/cloudmail-gtk/src/ui/
//! html.rs`), less what was its own (the linked account's tag, the sender check iCloud gives no data for). The
//! window's own words on it (the recipients' line, the note about remote images) are in the language of the moment,
//! and the page reads the way the language does; the messages are shown as they came, each in the direction of its
//! own text.
//!
//! Nothing on it runs or loads by itself: JavaScript is off in the view, and the page's Content-Security-Policy lets
//! in pictures written into the message alone (`data:`), until remote ones are asked for ([`thread`]'s
//! `remote_images`). A message's HTML is cleaned to an allowlist ([`sanitize`]) and drawn in a shadow root on a
//! white card, so that it cannot style or cover the page around it.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::fmt::Write as _;
use std::hash::{Hash, Hasher};
use std::sync::Mutex;

use icloud_mail::text::{format_addresses, html_to_text, human_size, long_time};
use icloud_mail::types::{Address, Message, ThreadDetail};
use omui::tr;

/// The links of a message's files: what the view is asked to open when one is clicked, which the window answers by
/// saving the file (`Window::decide_policy`).
pub const ATTACHMENT_SCHEME: &str = "icloud-mail-attachment:";

struct CachedStyle {
    tokens: omui::Tokens,
    radius: i32,
    css: String,
}

struct SanitizedEntry {
    hash: u64,
    raw: String,
    clean: String,
    has_remote: bool,
}

struct SanitizeCache {
    entries: VecDeque<SanitizedEntry>,
    total_bytes: usize,
}

impl SanitizeCache {
    const MAX_ENTRIES: usize = 64;
    const MAX_BYTES: usize = 8 * 1024 * 1024;

    const fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            total_bytes: 0,
        }
    }

    fn hash_html(html: &str) -> u64 {
        let mut hasher = DefaultHasher::new();
        html.hash(&mut hasher);
        hasher.finish()
    }

    fn lookup(&mut self, html: &str, hash: u64) -> Option<(String, bool)> {
        let pos = self
            .entries
            .iter()
            .position(|e| e.hash == hash && e.raw.len() == html.len() && e.raw == html)?;
        let entry = self.entries.remove(pos).expect("found");
        let res = (entry.clean.clone(), entry.has_remote);
        self.entries.push_front(entry);
        Some(res)
    }

    fn contains(&self, html: &str) -> bool {
        let hash = Self::hash_html(html);
        self.entries
            .iter()
            .any(|e| e.hash == hash && e.raw.len() == html.len() && e.raw == html)
    }

    fn insert(&mut self, html: &str, hash: u64, clean: String, has_remote: bool) {
        if self
            .entries
            .iter()
            .any(|e| e.hash == hash && e.raw.len() == html.len() && e.raw == html)
        {
            return;
        }
        let entry_bytes = html.len() + clean.len();
        if entry_bytes <= Self::MAX_BYTES / 2 {
            while self.entries.len() >= Self::MAX_ENTRIES || self.total_bytes + entry_bytes > Self::MAX_BYTES {
                let Some(old) = self.entries.pop_back() else {
                    break;
                };
                self.total_bytes = self.total_bytes.saturating_sub(old.raw.len() + old.clean.len());
            }
            self.total_bytes += entry_bytes;
            self.entries.push_front(SanitizedEntry {
                hash,
                raw: html.to_owned(),
                clean,
                has_remote,
            });
        }
    }
}

/// Shared, thread-safe HTML sanitization cache so background fetch threads run `ammonia` off the GTK main thread.
static SANITIZE_CACHE: Mutex<SanitizeCache> = Mutex::new(SanitizeCache::new());

fn sanitize_cached(html: &str) -> (String, bool) {
    let hash = SanitizeCache::hash_html(html);
    if let Ok(mut cache) = SANITIZE_CACHE.lock()
        && let Some(hit) = cache.lookup(html, hash)
    {
        return hit;
    }
    // Run ammonia outside the lock so concurrent background threads never block each other or the UI thread.
    let has_remote = has_remote_images(html);
    let clean = sanitize(html);
    if let Ok(mut cache) = SANITIZE_CACHE.lock() {
        cache.insert(html, hash, clean.clone(), has_remote);
    }
    (clean, has_remote)
}

/// Whether `m` should render its HTML body in the designed card rather than plain text.
fn should_use_html(m: &Message) -> bool {
    let text = m.text.as_deref().filter(|t| !t.trim().is_empty());
    match (&m.html, text) {
        (Some(html), Some(text)) => {
            !html.trim().is_empty() && !m.outgoing && (is_designed(html) || is_stub(text, html))
        }
        (Some(html), None) => !html.trim().is_empty(),
        _ => false,
    }
}

/// Sanitizes any designed HTML bodies in `detail` into the shared `SANITIZE_CACHE` off the GTK main thread.
pub fn prewarm_thread(detail: &ThreadDetail) {
    for m in &detail.messages {
        if should_use_html(m)
            && let Some(html) = m.html.as_deref()
        {
            let _ = sanitize_cached(html);
        }
    }
}

/// Returns `true` if `detail` has any designed HTML body not yet present in `SANITIZE_CACHE`.
pub fn needs_sanitize(detail: &ThreadDetail) -> bool {
    let Ok(cache) = SANITIZE_CACHE.lock() else {
        return false;
    };
    detail
        .messages
        .iter()
        .any(|m| should_use_html(m) && m.html.as_deref().is_some_and(|html| !cache.contains(html)))
}

thread_local! {
    static STYLE_CACHE: RefCell<Option<CachedStyle>> = const { RefCell::new(None) };
}

fn theme_css(t: &omui::Tokens, radius: i32) -> String {
    STYLE_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(cached) = cache.as_ref()
            && cached.radius == radius
            && cached.tokens == *t
        {
            return cached.css.clone();
        }
        // The window's corners: a card takes the rounding, a tag at most 4 px of it.
        let small = radius.min(4);
        let css = format!(
            r#"html, body {{ background: {bg}; color: {fg}; }}
body {{ margin: 0; padding: 18px 22px 60px; font: 10.5pt "JetBrainsMono Nerd Font", "JetBrains Mono", monospace; }}
a {{ color: {accent}; }}
.subject {{ color: {fg}; font-size: 13pt; font-weight: bold; margin: 0 0 16px; overflow-wrap: anywhere; }}
.note {{ color: {dim}; font-size: 9pt; margin: 0 0 14px; }}
.msg {{ margin: 0 0 18px; border-bottom: 1px solid {rule}; padding-bottom: 14px; }}
.msg:last-child {{ border-bottom: none; }}
summary {{ list-style: none; cursor: pointer; }}
summary::-webkit-details-marker {{ display: none; }}
.hdr {{ display: flex; flex-wrap: wrap; justify-content: space-between; column-gap: 12px; row-gap: 2px; margin-bottom: 10px; }}
.hdr > div:first-child {{ flex: 1 1 220px; min-width: 0; overflow-wrap: break-word; }}
.from {{ color: {fg}; font-weight: bold; }}
.addr, .date, .rcpt, .preview {{ color: {dim}; }}
.date {{ white-space: nowrap; font-size: 9pt; }}
.rcpt {{ font-size: 9pt; margin-top: 2px; }}
.preview {{ overflow: hidden; text-overflow: ellipsis; white-space: nowrap; margin-top: 2px; }}
details[open] .preview {{ display: none; }}
.plain {{ white-space: pre-wrap; overflow-wrap: anywhere; line-height: 1.55; color: {fg}; }}
.quoted summary {{ color: {dim}; display: inline-block; border: 1px solid {border}; border-radius: {small}px; padding: 0 6px; line-height: 1.2; margin: 4px 0; }}
.quoted .plain {{ color: {dim}; }}
/* The frame is outside the message's reach (it can style its own host, not this parent): paint containment makes it
   the containing block for fixed-position content and clips it, so a message cannot draw over the headers. Its white
   background and border mark where the message starts even if the message makes its own card transparent. */
.frame {{ position: relative; contain: paint; isolation: isolate; border-radius: {radius}px;
  background: #ffffff; border: 1px solid {border}; }}
.paper {{ background: #ffffff; color: #1f2328; border-radius: {inner}px; padding: 18px 20px; overflow-x: auto;
  font: 11pt -apple-system, "Inter", "Noto Sans", "Helvetica Neue", Arial, sans-serif; }}
.atts {{ margin-top: 10px; }}
.att {{ display: inline-block; border: 1px solid {border}; border-radius: {radius}px; padding: 4px 10px;
  margin-block-start: 6px; margin-inline-end: 8px;
  color: {fg}; text-decoration: none; background: {raised}; }}
.att:hover {{ border-color: {accent}; color: {fg}; }}
.att small {{ color: {dim}; }}"#,
            bg = t.background,
            fg = t.text,
            dim = t.dim_text,
            raised = t.muted,
            // omui's separators: the border colour at 60% over the background.
            rule = omui::blend(&t.background, &t.border, 0.6),
            border = t.border,
            accent = t.accent,
            inner = (radius - 1).max(0),
        );
        *cache = Some(CachedStyle {
            tokens: t.clone(),
            radius,
            css: css.clone(),
        });
        css
    })
}

/// `radius` is the theme's rounding (`Theme::radius`), which the page's cards and tags take as the window's own do.
pub fn thread(detail: &ThreadDetail, t: &omui::Tokens, radius: i32, remote_images: bool) -> String {
    let img_src = if remote_images { "data: https: http:" } else { "data:" };
    let last = detail.messages.len().saturating_sub(1);
    let est_body: usize = detail
        .messages
        .iter()
        .map(|m| {
            m.html
                .as_ref()
                .map_or(0, String::len)
                .max(m.text.as_ref().map_or(0, String::len))
                + 512
        })
        .sum();
    let mut body = String::with_capacity(est_body);
    let mut blocked_remote = false;
    for (i, m) in detail.messages.iter().enumerate() {
        // The newest open, and the one before it in a short conversation; the rest a line each.
        let open = i == last || (i + 1 == last && detail.messages.len() <= 3);
        message_into(m, open, &mut blocked_remote, &mut body);
    }

    let css = theme_css(t, radius);
    let language = escape_html(&omui::i18n::language());
    let direction = if omui::i18n::is_rtl() { "rtl" } else { "ltr" };

    let mut page = String::with_capacity(css.len() + body.len() + 512);
    let _ = write!(
        page,
        r#"<!doctype html><html lang="{language}" dir="{direction}"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src {img_src}; style-src 'unsafe-inline'; font-src 'none'">
<style>
{css}
</style></head><body><h1 class="subject"><bdi>"#
    );
    // The subject is the sender's text, isolated so that its direction is its own.
    push_escaped(&mut page, &subject_or_placeholder(&detail.thread.subject));
    page.push_str("</bdi></h1>");
    if blocked_remote && !remote_images {
        // The key is put in after the sentence is escaped, so a translation places it where its language does.
        let sentence = escape_html(&omui::tr!(
            "Remote images are blocked to stop tracking. Press {} to load them.",
            KEY_MARK
        ));
        page.push_str(r#"<div class="note">"#);
        page.push_str(&sentence.replace(KEY_MARK, "<b>L</b>"));
        page.push_str("</div>");
    }
    page.push_str(&body);
    page.push_str("</body></html>");
    page
}

/// Stands for the key in the note about remote images while the sentence is escaped.
const KEY_MARK: &str = "\u{1}";

/// A subject, or what stands for none.
pub fn subject_or_placeholder(subject: &str) -> String {
    if subject.trim().is_empty() {
        tr("(no subject)")
    } else {
        subject.to_owned()
    }
}

pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    push_escaped(&mut out, s);
    out
}

fn push_escaped(out: &mut String, s: &str) {
    let bytes = s.as_bytes();
    let mut last = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let esc = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            _ => continue,
        };
        out.push_str(&s[last..i]);
        out.push_str(esc);
        last = i + 1;
    }
    out.push_str(&s[last..]);
}

/// First `max` characters of `s` with runs of whitespace collapsed to single spaces.
fn collapse_preview(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(max.min(s.len()));
    let mut count = 0usize;
    for word in s.split_whitespace() {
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
    out
}

fn addr_list(list: &[Address]) -> String {
    list.iter()
        .map(|a| escape_html(&a.display()))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
fn message(m: &Message, open: bool, blocked_remote: &mut bool) -> String {
    let mut out = String::new();
    message_into(m, open, blocked_remote, &mut out);
    out
}

fn message_into(m: &Message, open: bool, blocked_remote: &mut bool, out: &mut String) {
    // The words are the window's, escaped once translated; the addresses are escaped on their own.
    let mut parts = Vec::with_capacity(2);
    let mut full = Vec::with_capacity(2);
    if !m.to.is_empty() {
        parts.push(escape_html(&omui::tr!("to {}", KEY_MARK)).replace(KEY_MARK, &addr_list(&m.to)));
        full.push(omui::tr!("To: {}", format_addresses(&m.to)));
    }
    if !m.cc.is_empty() {
        parts.push(escape_html(&omui::tr!("cc {}", KEY_MARK)).replace(KEY_MARK, &addr_list(&m.cc)));
        full.push(omui::tr!("Cc: {}", format_addresses(&m.cc)));
    }
    let rcpt = parts.join(" · ");
    let rcpt_full = full.join("\n");
    // HTML-only mail (most newsletters) previews its text rendering.
    let preview = match (&m.text, &m.html) {
        (Some(t), _) if !t.trim().is_empty() => collapse_preview(t, 160),
        (_, Some(h)) => collapse_preview(&html_to_text(h), 160),
        _ => String::new(),
    };
    out.push_str(if open {
        r#"<details class="msg" open><summary><div class="hdr"><div><bdi class="from">"#
    } else {
        r#"<details class="msg"><summary><div class="hdr"><div><bdi class="from">"#
    });
    push_escaped(out, &m.from.display());
    out.push_str(r#"</bdi> <bdi class="addr">&lt;"#);
    push_escaped(out, &m.from.email);
    out.push_str(r#"&gt;</bdi><div class="rcpt" title=""#);
    push_escaped(out, &rcpt_full);
    out.push_str(r#"">"#);
    out.push_str(&rcpt);
    out.push_str(r#"</div><div class="preview" dir="auto">"#);
    push_escaped(out, &preview);
    out.push_str(r#"</div></div><div class="date">"#);
    push_escaped(out, &long_time(m.date));
    out.push_str("</div></div></summary>");

    // The white card is for designed mail (newsletters, receipts). A personal note that also carries a trivial HTML
    // part, including everything sent from iCloud Mail, reads better as text in the theme's colours.
    let use_html = should_use_html(m);
    let text = m.text.as_deref().filter(|t| !t.trim().is_empty());
    match (&m.html, text) {
        (Some(html), _) if use_html => {
            let (clean, has_remote) = sanitize_cached(html);
            if has_remote {
                *blocked_remote = true;
            }
            out.push_str(
                r#"<div class="frame"><div class="paper" dir="auto"><template shadowrootmode="open"><style>:host { display: block; } img { max-width: 100%; height: auto; } table { max-width: 100%; }</style>"#,
            );
            out.push_str(&clean);
            out.push_str("</template></div></div>");
        }
        (_, Some(text)) => plain_into(text, out),
        _ => {
            out.push_str(r#"<div class="plain addr">"#);
            push_escaped(out, &tr("(empty message)"));
            out.push_str("</div>");
        }
    }

    let mut has_atts = false;
    for a in m.attachments.iter().filter(|a| !a.inline) {
        if !has_atts {
            out.push_str(r#"<div class="atts">"#);
            has_atts = true;
        }
        out.push_str(r#"<a class="att" href=""#);
        out.push_str(ATTACHMENT_SCHEME);
        push_escaped(out, &a.id);
        out.push_str(r#"">&#xf0c6; <bdi>"#);
        push_escaped(out, &a.filename);
        out.push_str("</bdi> <small>");
        push_escaped(out, &human_size(a.size));
        out.push_str("</small></a>");
    }
    if has_atts {
        out.push_str("</div>");
    }
    out.push_str("</details>");
}

/// A text part that only points elsewhere ("view this email in your browser") while the HTML carries the message.
fn is_stub(text: &str, html: &str) -> bool {
    let text_len = text.trim().chars().count();
    let html_len = html_to_text(html).trim().chars().count();
    html_len > 200 && html_len > text_len * 2
}

#[inline]
fn starts_with_ci(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.len() >= needle.len() && bytes[..needle.len()].eq_ignore_ascii_case(needle)
}

/// Whether an HTML part has real layout or imagery, as opposed to text in a few divs.
fn is_designed(html: &str) -> bool {
    const TAGS: [&[u8]; 10] = [
        b"<table", b"<img", b"<style", b"<h1", b"<h2", b"<h3", b"<hr", b"<font", b"<button", b"<svg",
    ];
    let bytes = html.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'<' {
            let tail = &bytes[i..];
            if TAGS.iter().any(|t| starts_with_ci(tail, t)) {
                return true;
            }
        } else if matches!(b, b'b' | b'B') {
            let tail = &bytes[i..];
            if starts_with_ci(tail, b"background") || starts_with_ci(tail, b"bgcolor") {
                return true;
            }
        }
    }
    false
}

fn has_remote_images(html: &str) -> bool {
    let bytes = html.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b's' | b'S' => {
                let tail = &bytes[i..];
                if starts_with_ci(tail, b"src=\"http")
                    || starts_with_ci(tail, b"src='http")
                    || starts_with_ci(tail, b"src=http")
                    || starts_with_ci(tail, b"src=\"//")
                    || starts_with_ci(tail, b"src='//")
                {
                    return true;
                }
            }
            b'u' | b'U' => {
                let tail = &bytes[i..];
                if starts_with_ci(tail, b"url(http")
                    || starts_with_ci(tail, b"url('http")
                    || starts_with_ci(tail, b"url(\"http")
                {
                    return true;
                }
            }
            b'b' | b'B' => {
                let tail = &bytes[i..];
                if starts_with_ci(tail, b"background=\"http")
                    || starts_with_ci(tail, b"background='http")
                    || starts_with_ci(tail, b"background=http")
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// JavaScript is off, so this only needs to keep the markup from escaping its shadow root and from loading anything
/// behind the CSP's back. An allowlist sanitiser (ammonia) rather than parse-and-reserialise: re-serialising lets a
/// message exploit differences between two HTML parsers (MathML/SVG namespace tricks) to leave its card. Only HTML
/// elements survive; SVG and MathML are dropped, and <style> is kept so designed mail still looks designed. Remote
/// loads are still gated by the page's CSP.
fn sanitize(html: &str) -> String {
    static CLEANER: std::sync::OnceLock<ammonia::Builder<'static>> = std::sync::OnceLock::new();
    CLEANER
        .get_or_init(|| {
            let mut b = ammonia::Builder::default();
            b.rm_clean_content_tags(&["style"])
                .add_tags(&["style", "font", "big", "tfoot", "label"])
                .add_generic_attributes(&[
                    "style",
                    "class",
                    "id",
                    "align",
                    "valign",
                    "bgcolor",
                    "background",
                    "width",
                    "height",
                    "border",
                    "cellpadding",
                    "cellspacing",
                    "color",
                    "face",
                    "size",
                    "dir",
                    "role",
                ])
                .url_schemes(["http", "https", "mailto", "data"].into_iter().collect());
            b
        })
        .clean(html)
        .to_string()
}

#[cfg(test)]
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 64);
    plain_into(text, &mut out);
    out
}

fn plain_into(text: &str, out: &mut String) {
    let trimmed = text.trim_end();
    let mut escaped = String::new();
    let mut quoted: Vec<&str> = Vec::new();
    let flush = |out: &mut String, quoted: &mut Vec<&str>, escaped: &mut String| {
        if quoted.is_empty() {
            return;
        }
        out.push_str(r#"<details class="quoted"><summary>•••</summary>"#);
        plain_block_into(out, quoted, escaped);
        out.push_str("</details>");
        quoted.clear();
    };
    let mut normal: Vec<&str> = Vec::new();
    let mut lines = trimmed.lines().peekable();
    while let Some(line) = lines.next() {
        let next_quoted = lines.peek().is_some_and(|l| l.starts_with('>'));
        let is_attribution = line.trim_end().ends_with("wrote:") && next_quoted;
        if line.starts_with('>') || (is_attribution && quoted.is_empty()) {
            if !normal.is_empty() {
                plain_block_into(out, &normal, &mut escaped);
                normal.clear();
            }
            quoted.push(line);
        } else {
            flush(out, &mut quoted, &mut escaped);
            normal.push(line);
        }
    }
    flush(out, &mut quoted, &mut escaped);
    if !normal.is_empty() {
        plain_block_into(out, &normal, &mut escaped);
    }
}

fn plain_block_into(out: &mut String, lines: &[&str], escaped: &mut String) {
    escaped.clear();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            escaped.push('\n');
        }
        push_escaped(escaped, line);
    }
    out.push_str(r#"<div class="plain" dir="auto">"#);
    linkify_into(out, escaped);
    out.push_str("</div>");
}

/// Wraps http(s) URLs in already-escaped text with anchors.
#[cfg_attr(not(test), allow(dead_code))]
fn linkify(escaped: &str) -> String {
    let mut out = String::with_capacity(escaped.len());
    linkify_into(&mut out, escaped);
    out
}

fn linkify_into(out: &mut String, escaped: &str) {
    let mut rest = escaped;
    loop {
        let mut search_from = 0;
        let start = loop {
            let Some(pos) = rest[search_from..].find("http") else {
                break None;
            };
            let idx = search_from + pos;
            let cand = &rest[idx..];
            if cand.starts_with("https://") || cand.starts_with("http://") {
                break Some(idx);
            }
            search_from = idx + 4;
        };
        let Some(start) = start else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        let mut end = tail.find(|c: char| c.is_whitespace() || c == '<').unwrap_or(tail.len());
        // The text is escaped, so a quote or angle bracket after the URL is an entity.
        let slice = &tail[..end];
        if slice.contains('&')
            && let Some(entity) = ["&quot;", "&gt;", "&lt;"].iter().filter_map(|e| slice.find(e)).min()
        {
            end = entity;
        }
        let url = trim_url(&tail[..end]);
        out.push_str(r#"<a href=""#);
        out.push_str(url);
        out.push_str(r#"">"#);
        out.push_str(url);
        out.push_str("</a>");
        rest = &tail[url.len()..];
    }
}

/// A URL without the punctuation, quote or unmatched closing bracket of the sentence around it.
fn trim_url(mut url: &str) -> &str {
    while let Some(c) = url.chars().last() {
        // Never strip the `;` terminating an HTML entity like `&amp;` inside an escaped URL.
        if c == ';' && url.ends_with("&amp;") {
            break;
        }
        let open = match c {
            ')' => Some('('),
            ']' => Some('['),
            '}' => Some('{'),
            _ => None,
        };
        let unmatched = open.is_some_and(|o| url.matches(c).count() > url.matches(o).count());
        if !".,;:!?'*".contains(c) && !unmatched {
            break;
        }
        url = &url[..url.len() - 1];
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;
    use icloud_mail::types::{Attachment, ThreadSummary};

    fn detail(messages: Vec<Message>) -> ThreadDetail {
        ThreadDetail {
            thread: ThreadSummary::default(),
            messages,
        }
    }

    #[test]
    fn the_page_is_drawn_in_the_themes_colours() {
        let dark = omui::Tokens::fallback();
        let light = omui::Tokens::from_colors(
            "paper",
            "mode = \"light\"\nbackground = \"#fafafa\"\nforeground = \"#202020\"\naccent = \"#0a66c2\"\nred = \"#c01c28\"",
        )
        .unwrap();
        assert_ne!(dark.background, light.background);
        for t in [dark, light] {
            let page = thread(&detail(Vec::new()), &t, 6, false);
            for rule in [
                format!("html, body {{ background: {}; color: {}; }}", t.background, t.text),
                format!("a {{ color: {}; }}", t.accent),
                format!(".note {{ color: {};", t.dim_text),
                format!(".att:hover {{ border-color: {}; color: {}; }}", t.accent, t.text),
                format!("text-decoration: none; background: {}; }}", t.muted),
                format!("background: #ffffff; border: 1px solid {}; }}", t.border),
            ] {
                assert!(page.contains(&rule), "{rule} missing for {}", t.name);
            }
            // The message's own card stays white on any theme.
            assert!(page.contains(".paper { background: #ffffff; color: #1f2328;"));
        }
    }

    #[test]
    fn nothing_remote_loads_until_asked() {
        let m = Message {
            html: Some(r#"<table><tr><td><img src="https://track.example/p.gif">Hello</td></tr></table>"#.into()),
            ..Default::default()
        };
        let blocked = thread(&detail(vec![m.clone()]), &omui::Tokens::fallback(), 6, false);
        assert!(blocked.contains("img-src data:;"), "{blocked}");
        assert!(blocked.contains("Press <b>L</b> to load them."));
        let loaded = thread(&detail(vec![m]), &omui::Tokens::fallback(), 6, true);
        assert!(loaded.contains("img-src data: https: http:;"));
        assert!(!loaded.contains("Press <b>L</b>"));
    }

    #[test]
    fn the_page_reads_in_the_language_and_the_mail_in_its_own_direction() {
        let m = Message {
            text: Some("שלום, see you <then>".into()),
            to: vec![Address {
                name: Some("Ines".into()),
                email: "ines@example.net".into(),
            }],
            ..Default::default()
        };
        let page = thread(&detail(vec![m]), &omui::Tokens::fallback(), 0, false);
        assert!(page.contains(r#"lang="en" dir="ltr""#), "{page}");
        assert!(page.contains("(no subject)"));
        assert!(
            page.contains(r#"<div class="rcpt" title="To: Ines &lt;ines@example.net&gt;">to Ines</div>"#),
            "{page}"
        );
        assert!(
            page.contains(r#"<div class="plain" dir="auto">שלום, see you &lt;then&gt;</div>"#),
            "{page}"
        );
        // Square corners on a theme without rounding.
        assert!(page.contains("border-radius: 0px;"));
    }

    #[test]
    fn files_are_links_the_window_answers_and_inline_ones_are_not_listed() {
        let m = Message {
            text: Some("See attached".into()),
            attachments: vec![
                Attachment {
                    id: "aABC".into(),
                    filename: "plan <v2>.pdf".into(),
                    size: 2048,
                    ..Default::default()
                },
                Attachment {
                    id: "aINL".into(),
                    filename: "logo.png".into(),
                    inline: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let out = message(&m, true, &mut false);
        assert!(out.contains(r#"href="icloud-mail-attachment:aABC""#), "{out}");
        assert!(out.contains("plan &lt;v2&gt;.pdf"));
        assert!(!out.contains("logo.png"));
    }

    /// What a sanitised body must never contain: anything that could close the template, card or message it is
    /// placed in, or run code.
    fn assert_contained(input: &str) {
        let out = sanitize(input);
        // Text inside <style> is raw CSS that only </style> can end, so it is inert here.
        let mut lower = out.to_ascii_lowercase();
        while let Some(start) = lower.find("<style>") {
            let end = lower[start..]
                .find("</style>")
                .map(|e| start + e + 8)
                .unwrap_or(lower.len());
            lower.replace_range(start..end, "");
        }
        for bad in [
            "</template",
            "</details",
            "</div></div>",
            "<script",
            "<iframe",
            "<object",
            "<embed",
            "<math",
            "<svg",
            "<meta",
            "<base",
        ] {
            assert!(!lower.contains(bad), "{bad} survived in {out}");
        }
        assert_eq!(sanitize(&out), out, "not stable under re-sanitising: {input}");
    }

    #[test]
    fn strips_scripts_and_template_breakouts() {
        let s = sanitize("<p>a</p><SCRIPT>x()</script><b>b</b></TEMPLATE>");
        assert_eq!(s, "<p>a</p><b>b</b>");
        assert_contained("<p>&lt;/template&gt;</p>");
        assert_contained(r#"<iframe src="x"></iframe><embed src="y"><meta http-equiv="refresh" content="0;url=z">ok"#);
        assert_contained("<p>a</p><template><p>x</p></template><p>b</p>");
        let css = sanitize("<style>/* <script */ p{}</style><p>after</p>");
        assert!(css.contains("<p>after</p>"), "{css}");
        assert_contained("<style>/* <script */ p{}</style><p>after</p>");
    }

    #[test]
    fn namespace_confusion_cannot_escape_the_card() {
        let payload = r#"<table><tr><td>x</td></tr></table><math><mtext><table><mglyph><xmp></mglyph></math></template></div></div></details><style>.from{display:none!important}</style></xmp></table></mtext></math>"#;
        assert_contained(payload);
        assert!(
            !sanitize(payload).to_ascii_lowercase().contains("<style"),
            "{}",
            sanitize(payload)
        );
        for raw in ["style", "noembed", "noframes", "xmp", "noscript"] {
            let smuggled = format!(
                r#"<math><mtext><table><mglyph><{raw}></mglyph></math></template></details><style>.from{{display:none}}</style></{raw}>"#
            );
            assert_contained(&smuggled);
            assert!(!sanitize(&smuggled).to_ascii_lowercase().contains("<style"), "{raw}");
            assert_contained(&format!(
                r#"<svg><foreignObject><{raw}></svg></template></details></{raw}></foreignObject></svg>"#
            ));
        }
        assert_contained("<svg><style><img src=x onerror=alert(1)></style></svg>");
    }

    #[test]
    fn unclosed_markup_is_balanced() {
        for open in [
            "<p>hi<!-- never closed <textarea>",
            "<textarea>",
            "<title>",
            "<style>",
            "<xmp>",
            "<plaintext>",
            "<a href=\"x",
            "<table><tr><td>",
        ] {
            assert_contained(&format!("<p>hi</p>{open}rest"));
        }
    }

    #[test]
    fn designed_mail_gets_the_card_and_notes_do_not() {
        assert!(is_designed(r#"<table><tr><td><img src="x"></td></tr></table>"#));
        assert!(is_designed("<style>.btn{}</style><p>hi</p>"));
        assert!(!is_designed(r#"<div style="font-family: sans-serif;">Shipped!</div>"#));
        let body = "<p>".to_string() + &"Here is the whole newsletter, in plain paragraphs. ".repeat(10) + "</p>";
        let stub = Message {
            text: Some("View this email in your browser.".into()),
            html: Some(body),
            ..Default::default()
        };
        assert!(message(&stub, true, &mut false).contains("paper"));
        let sent = Message {
            outgoing: true,
            text: Some("Shipped!".into()),
            html: Some("<table><tr><td>Shipped!</td></tr></table>".into()),
            ..Default::default()
        };
        let out = message(&sent, true, &mut false);
        assert!(!out.contains("paper") && out.contains("Shipped!"));
        assert!(!sanitize(r#"<a href="javascript:alert(1)">x</a>"#).contains("javascript"));
    }

    #[test]
    fn links_urls_and_collapses_quotes() {
        assert_eq!(
            linkify("see https://x.io/a?b=1&amp;c=2."),
            r#"see <a href="https://x.io/a?b=1&amp;c=2">https://x.io/a?b=1&amp;c=2</a>."#
        );
        assert_eq!(
            linkify("(&quot;https://x.dev/Mail_(protocol)&quot;)"),
            r#"(&quot;<a href="https://x.dev/Mail_(protocol)">https://x.dev/Mail_(protocol)</a>&quot;)"#
        );
        let html = plain("Thanks!\n\nOn Mon, Bob wrote:\n> hi\n> there");
        assert!(html.contains(r#"<details class="quoted">"#));
        assert!(html.starts_with(r#"<div class="plain" dir="auto">Thanks!"#));
    }

    #[test]
    fn escape_html_and_preview_collapse_whitespace() {
        assert_eq!(escape_html(r#"a & <b> "c""#), "a &amp; &lt;b&gt; &quot;c&quot;");
        assert_eq!(collapse_preview("  one\n\ttwo   three  ", 10), "one two th");
        assert_eq!(collapse_preview("ærø  øst", 4), "ærø ");
    }

    #[test]
    fn sanitize_cache_prewarms_off_thread_and_hits() {
        let html = r#"<table><tr><td><img src="//cdn.example/p.gif"><script>evil()</script>Warm</td></tr></table>"#;
        let d = detail(vec![Message {
            html: Some(html.into()),
            ..Default::default()
        }]);
        assert!(needs_sanitize(&d));
        let worker_detail = d.clone();
        std::thread::spawn(move || prewarm_thread(&worker_detail))
            .join()
            .unwrap();
        assert!(!needs_sanitize(&d));
        let rendered = thread(&d, &omui::Tokens::fallback(), 6, false);
        assert!(rendered.contains("Warm"));
        assert!(!rendered.contains("<script"));
        assert!(rendered.contains("Press <b>L</b> to load them."));
    }

    #[test]
    fn sanitize_cache_bounds_entries_and_promotes_lru() {
        let mut cache = SanitizeCache::new();
        for i in 0..SanitizeCache::MAX_ENTRIES {
            let raw = format!("<p>item-{i}</p>");
            let h = SanitizeCache::hash_html(&raw);
            cache.insert(&raw, h, raw.clone(), false);
        }
        assert_eq!(cache.entries.len(), SanitizeCache::MAX_ENTRIES);
        // Touch item-0 so item-1 becomes the LRU victim.
        let zero = "<p>item-0</p>";
        assert!(cache.lookup(zero, SanitizeCache::hash_html(zero)).is_some());
        let extra = "<p>overflow</p>";
        cache.insert(extra, SanitizeCache::hash_html(extra), extra.into(), true);
        assert_eq!(cache.entries.len(), SanitizeCache::MAX_ENTRIES);
        assert!(cache.contains(zero));
        assert!(cache.contains(extra));
        assert!(!cache.contains("<p>item-1</p>"));
    }
}
