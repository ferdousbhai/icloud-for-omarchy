//! The editor's Markdown, styled in the theme's colours: formatting only,
//! the text stays the Markdown as written. Headings are bold and larger,
//! quotes dim and italic, list markers and checkboxes in the accent (a done
//! item struck through), and inline bold, italic, strikethrough, code and
//! links as they read. Their marks (`#`, `**`, a link's target) show, muted,
//! only on the line the cursor is on, and are hidden elsewhere.

use std::cell::{Cell, RefCell};

use gtk::{pango, prelude::*};

/// The longest line (in characters) whose inline emphasis, code and links
/// are styled: longer ones are not prose (a pasted blob), and keep their
/// line shape only.
const INLINE_LIMIT: usize = 8 * 1024;

#[derive(Clone, Copy)]
enum TagId {
    H1 = 0,
    H2 = 1,
    H3 = 2,
    Mark = 3,
    Hidden = 4,
    Muted = 5,
    Quote = 6,
    Accent = 7,
    Done = 8,
    Bold = 9,
    Italic = 10,
    Strike = 11,
    Code = 12,
    Link = 13,
    Rule = 14,
}

impl TagId {
    fn from_name(name: &str) -> Option<TagId> {
        match name {
            "h1" => Some(Self::H1),
            "h2" => Some(Self::H2),
            "h3" => Some(Self::H3),
            "mark" => Some(Self::Mark),
            "hidden" => Some(Self::Hidden),
            "muted" => Some(Self::Muted),
            "quote" => Some(Self::Quote),
            "accent" => Some(Self::Accent),
            "done" => Some(Self::Done),
            "bold" => Some(Self::Bold),
            "italic" => Some(Self::Italic),
            "strike" => Some(Self::Strike),
            "code" => Some(Self::Code),
            "link" => Some(Self::Link),
            "rule" => Some(Self::Rule),
            _ => None,
        }
    }
}

pub struct Highlighter {
    buffer: gtk::TextBuffer,
    /// Cached `TextTag` handles matching `TagId` order, avoiding string lookups per line.
    tags: [gtk::TextTag; 15],
    /// The line whose marks show; None while the editor has no focus.
    active: Cell<Option<i32>>,
    /// Reusable scratch buffers for single-line restyling.
    scratch: RefCell<(Vec<char>, Vec<Span>)>,
}

impl Highlighter {
    pub fn new(buffer: &gtk::TextBuffer) -> Highlighter {
        let table = buffer.tag_table();
        let add = |name: &str| {
            let tag = gtk::TextTag::new(Some(name));
            table.add(&tag);
            tag
        };
        let h1 = add("h1");
        h1.set_properties(&[("weight", &700), ("scale", &1.6f64)]);
        let h2 = add("h2");
        h2.set_properties(&[("weight", &700), ("scale", &1.25f64)]);
        let h3 = add("h3");
        h3.set_properties(&[("weight", &700), ("scale", &1.08f64)]);
        let mark = add("mark");
        let hidden = add("hidden");
        hidden.set_invisible(true);
        let muted = add("muted");
        let quote = add("quote");
        quote.set_style(pango::Style::Italic);
        let accent = add("accent");
        let done = add("done");
        done.set_strikethrough(true);
        let bold = add("bold");
        bold.set_weight(700);
        let italic = add("italic");
        italic.set_style(pango::Style::Italic);
        let strike = add("strike");
        strike.set_strikethrough(true);
        let code = add("code");
        code.set_family(Some("monospace"));
        let link = add("link");
        link.set_underline(pango::Underline::Single);
        let rule = add("rule");
        let this = Highlighter {
            buffer: buffer.clone(),
            tags: [
                h1, h2, h3, mark, hidden, muted, quote, accent, done, bold, italic, strike, code, link, rule,
            ],
            active: Cell::new(None),
            scratch: RefCell::new((Vec::new(), Vec::new())),
        };
        if let Some(theme) = omui::Theme::get() {
            this.set_colours(&theme.tokens());
        }
        this
    }

    /// The theme's colours on the tags.
    pub fn set_colours(&self, t: &omui::Tokens) {
        let muted = omui::blend(&t.dim_text, &t.background, 0.25);
        let code = omui::blend(&t.text, &t.background, 0.9);
        for (id, colour) in [
            (TagId::Mark, muted.as_str()),
            (TagId::Muted, &muted),
            (TagId::Rule, &muted),
            (TagId::Done, &muted),
            (TagId::Quote, &t.dim_text),
            (TagId::Accent, &t.accent),
            (TagId::Link, &t.accent),
        ] {
            self.tags[id as usize].set_foreground(Some(colour));
        }
        self.tags[TagId::Code as usize].set_background(Some(&code));
    }

    pub fn active_line(&self) -> Option<i32> {
        self.active.get()
    }

    /// Moves the line whose marks show (None: no line's), restyling the two.
    pub fn set_active_line(&self, line: Option<i32>) {
        let was = self.active.replace(line);
        if was != line {
            for line in [was, line].into_iter().flatten() {
                self.line(line);
            }
        }
    }

    /// Styles lines `from..=to` (clamped to the buffer's line count).
    pub fn lines(&self, from: i32, to: i32) {
        let last = self.buffer.line_count() - 1;
        if last < 0 {
            return;
        }
        let from = from.clamp(0, last);
        let to = to.clamp(from, last);
        for line in from..=to {
            self.line(line);
        }
    }

    /// Styles every line again.
    pub fn all(&self) {
        for line in 0..self.buffer.line_count() {
            self.line(line);
        }
    }

    fn line(&self, line: i32) {
        let Some(start) = self.buffer.iter_at_line(line) else {
            return;
        };
        let mut end = start;
        if !end.ends_line() {
            end.forward_to_line_end();
        }
        for tag in &self.tags {
            self.buffer.remove_tag(tag, &start, &end);
        }
        let mut scratch = self.scratch.borrow_mut();
        let (text, out) = &mut *scratch;
        text.clear();
        text.extend(self.buffer.text(&start, &end, true).chars());
        out.clear();
        spans_into(text, out);
        let apply = |id: TagId, from: usize, to: usize| {
            if to > from {
                let mut a = start;
                a.set_line_offset(from as i32);
                let mut b = start;
                b.set_line_offset(to as i32);
                self.buffer.apply_tag(&self.tags[id as usize], &a, &b);
            }
        };
        let mark_id = if self.active.get() == Some(line) {
            TagId::Mark
        } else {
            TagId::Hidden
        };
        for span in out.iter() {
            match *span {
                Span::Mark(a, b) => apply(mark_id, a, b),
                Span::Style(name, a, b) => {
                    if let Some(id) = TagId::from_name(name) {
                        apply(id, a, b);
                    }
                }
            }
        }
    }
}

/// What styling a line asks for, in the order it is applied.
#[derive(Debug, PartialEq, Eq)]
enum Span {
    /// A Markdown mark, shown muted on the active line and hidden elsewhere.
    Mark(usize, usize),
    Style(&'static str, usize, usize),
}

/// The spans of one line (character offsets).
#[cfg_attr(not(test), allow(dead_code))]
fn spans(text: &[char]) -> Vec<Span> {
    let mut out = Vec::new();
    spans_into(text, &mut out);
    out
}

fn spans_into(text: &[char], out: &mut Vec<Span>) {
    let n = text.len();
    let indent = text.iter().take_while(|c| c.is_whitespace()).count();
    // Line shapes first, so inline emphasis inside them still shows.
    let hashes = text.iter().take_while(|c| **c == '#').count();
    if (1..=6).contains(&hashes) && text.get(hashes).is_some_and(|c| c.is_whitespace()) {
        let level = match hashes {
            1 => "h1",
            2 => "h2",
            _ => "h3",
        };
        out.push(Span::Style(level, 0, n));
        let marks = hashes + text[hashes..].iter().take_while(|c| c.is_whitespace()).count();
        out.push(Span::Mark(0, marks));
    } else if is_rule(text) {
        out.push(Span::Style("rule", 0, n));
    } else if text.get(indent) == Some(&'>') {
        out.push(Span::Style("quote", 0, n));
        out.push(Span::Style("accent", 0, indent + 1));
    } else if let Some(marker_end) = list_marker(text, indent) {
        let after = marker_end + text[marker_end..].iter().take_while(|c| c.is_whitespace()).count();
        let checkbox = after > marker_end
            && text.get(after) == Some(&'[')
            && text.get(after + 1).is_some_and(|c| matches!(c, ' ' | 'x' | 'X'))
            && text.get(after + 2) == Some(&']')
            && text.get(after + 3).is_some_and(|c| c.is_whitespace());
        if checkbox {
            if text[after + 1] != ' ' {
                out.push(Span::Style("done", after + 3, n));
            }
            out.push(Span::Style("accent", 0, after + 3));
        } else {
            out.push(Span::Style("accent", indent, marker_end));
        }
    }
    if n > INLINE_LIMIT {
        return;
    }
    // Single pass to see which inline markers exist on this line; plain prose
    // lines skip all six inline scans with zero allocations.
    const HAS_STAR: u8 = 1 << 0;
    const HAS_UNDER: u8 = 1 << 1;
    const HAS_TILDE: u8 = 1 << 2;
    const HAS_TICK: u8 = 1 << 3;
    const HAS_BRACKET: u8 = 1 << 4;
    let mut mask = 0u8;
    for &c in text {
        match c {
            '*' => mask |= HAS_STAR,
            '_' => mask |= HAS_UNDER,
            '~' => mask |= HAS_TILDE,
            '`' => mask |= HAS_TICK,
            '[' => mask |= HAS_BRACKET,
            _ => {}
        }
    }
    if mask == 0 {
        return;
    }
    if mask & HAS_STAR != 0 {
        push_paired(text, &['*', '*'], "bold", out);
    }
    if mask & HAS_UNDER != 0 {
        push_paired(text, &['_', '_'], "bold", out);
    }
    if mask & (HAS_STAR | HAS_UNDER) != 0 {
        push_italics(text, out);
    }
    if mask & HAS_TILDE != 0 {
        push_paired(text, &['~', '~'], "strike", out);
    }
    if mask & HAS_TICK != 0 {
        push_code(text, out);
    }
    if mask & HAS_BRACKET != 0 {
        push_links(text, out);
    }
}

/// One line as Pango markup, for a page (export-pdf): styled as in the
/// editor off the cursor's line, its marks left out. Its colours are fixed
/// inks, not the theme's: a page is printed on white paper, whatever the
/// desktop looks like.
pub fn markup(line: &str) -> String {
    const BIT_HIDDEN: u16 = 1 << 0;
    const BIT_H1: u16 = 1 << 1;
    const BIT_H2: u16 = 1 << 2;
    const BIT_H3: u16 = 1 << 3;
    const BIT_RULE: u16 = 1 << 4;
    const BIT_QUOTE: u16 = 1 << 5;
    const BIT_DONE: u16 = 1 << 6;
    const BIT_MUTED: u16 = 1 << 7;
    const BIT_BOLD: u16 = 1 << 8;
    const BIT_ITALIC: u16 = 1 << 9;
    const BIT_STRIKE: u16 = 1 << 10;
    const BIT_CODE: u16 = 1 << 11;
    const BIT_LINK: u16 = 1 << 12;
    const BIT_ACCENT: u16 = 1 << 13;

    let mut text = Vec::with_capacity(line.len());
    let mut offsets = Vec::with_capacity(line.len() + 1);
    for (byte_idx, c) in line.char_indices() {
        text.push(c);
        offsets.push(byte_idx);
    }
    offsets.push(line.len());
    let n = text.len();
    let mut line_spans = Vec::new();
    spans_into(&text, &mut line_spans);
    if line_spans.is_empty() {
        return gtk::glib::markup_escape_text(line).into();
    }
    let mut bits = vec![0u16; n];
    for span in line_spans {
        match span {
            Span::Mark(a, b) => {
                for slot in &mut bits[a.min(n)..b.min(n)] {
                    *slot |= BIT_HIDDEN;
                }
            }
            Span::Style(name, a, b) => {
                let bit = match name {
                    "h1" => BIT_H1,
                    "h2" => BIT_H2,
                    "h3" => BIT_H3,
                    "rule" => BIT_RULE,
                    "quote" => BIT_QUOTE,
                    "done" => BIT_DONE,
                    "muted" => BIT_MUTED,
                    "bold" => BIT_BOLD,
                    "italic" => BIT_ITALIC,
                    "strike" => BIT_STRIKE,
                    "code" => BIT_CODE,
                    "link" => BIT_LINK,
                    "accent" => BIT_ACCENT,
                    _ => 0,
                };
                if bit != 0 {
                    for slot in &mut bits[a.min(n)..b.min(n)] {
                        *slot |= bit;
                    }
                }
            }
        }
    }
    let mut out = String::with_capacity(line.len() + 32);
    let mut i = 0;
    while i < n {
        let m = bits[i];
        if m & BIT_HIDDEN != 0 {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < n && bits[j] == m {
            j += 1;
        }
        let run = gtk::glib::markup_escape_text(&line[offsets[i]..offsets[j]]);
        if m & !BIT_ACCENT == 0 {
            out.push_str(&run);
        } else {
            out.push_str("<span");
            if m & BIT_H1 != 0 {
                out.push_str(r#" size="160%""#);
            } else if m & BIT_H2 != 0 {
                out.push_str(r#" size="125%""#);
            } else if m & BIT_H3 != 0 {
                out.push_str(r#" size="108%""#);
            }
            if m & (BIT_H1 | BIT_H2 | BIT_H3 | BIT_BOLD) != 0 {
                out.push_str(r#" weight="bold""#);
            }
            if m & (BIT_QUOTE | BIT_ITALIC) != 0 {
                out.push_str(r#" style="italic""#);
            }
            if m & (BIT_DONE | BIT_STRIKE) != 0 {
                out.push_str(r#" strikethrough="true""#);
            }
            if m & BIT_CODE != 0 {
                out.push_str(r#" font_family="monospace""#);
            }
            if m & BIT_LINK != 0 {
                out.push_str(r#" underline="single""#);
            }
            if m & BIT_LINK != 0 {
                out.push_str(r##" foreground="#1a5fb4""##);
            } else if m & (BIT_RULE | BIT_DONE | BIT_MUTED) != 0 {
                out.push_str(r##" foreground="#777777""##);
            } else if m & BIT_QUOTE != 0 {
                out.push_str(r##" foreground="#555555""##);
            }
            if m & BIT_CODE != 0 {
                out.push_str(r##" background="#eeeeee""##);
            }
            out.push('>');
            out.push_str(&run);
            out.push_str("</span>");
        }
        i = j;
    }
    out
}

/// `---`, `***` or `___`, spaces allowed between.
fn is_rule(text: &[char]) -> bool {
    let mut first = None;
    let mut count = 0usize;
    for &c in text {
        if c.is_whitespace() {
            continue;
        }
        if !matches!(c, '-' | '*' | '_') {
            return false;
        }
        match first {
            None => {
                first = Some(c);
                count = 1;
            }
            Some(f) => {
                if count < 3 && c != f {
                    return false;
                }
                count += 1;
            }
        }
    }
    count >= 3
}

/// Where a list marker (`-`, `*`, `+`, `1.`, `1)`) ends, when the line starts
/// with one followed by a space.
fn list_marker(text: &[char], indent: usize) -> Option<usize> {
    let first = *text.get(indent)?;
    let end = if matches!(first, '-' | '*' | '+') {
        indent + 1
    } else {
        let digits = text[indent..].iter().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 || !text.get(indent + digits).is_some_and(|c| matches!(c, '.' | ')')) {
            return None;
        }
        indent + digits + 1
    };
    text.get(end).filter(|c| c.is_whitespace()).map(|_| end)
}

/// `<d>text<d>` for a two-character delimiter `d`, its text not starting or
/// ending with a space.
fn push_paired(text: &[char], d: &[char; 2], style: &'static str, out: &mut Vec<Span>) {
    let at = |i: usize| text.get(i..i + 2) == Some(&d[..]);
    let mut i = 0;
    while i + 2 < text.len() {
        if at(i) && !text[i + 2].is_whitespace() {
            let found = (i + 3..text.len().saturating_sub(1)).find(|&k| at(k) && !text[k - 1].is_whitespace());
            if let Some(k) = found {
                out.push(Span::Style(style, i + 2, k));
                out.push(Span::Mark(i, i + 2));
                out.push(Span::Mark(k, k + 2));
                i = k + 2;
                continue;
            }
        }
        i += 1;
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `*text*` or `_text_`: not part of a word or of `**`, its text with no
/// `*` or `_` in it and no space at either end.
fn push_italics(text: &[char], out: &mut Vec<Span>) {
    let mut i = 0;
    while i + 2 < text.len() {
        let c = text[i];
        let starts = matches!(c, '*' | '_')
            && (i == 0 || !(text[i - 1] == '*' || is_word(text[i - 1])))
            && !text[i + 1].is_whitespace()
            && !matches!(text[i + 1], '*' | '_');
        if starts {
            let mut k = i + 2;
            let mut found = None;
            while k < text.len() && !matches!(text[k - 1], '*' | '_') {
                let after = text.get(k + 1).copied();
                if text[k] == c && !text[k - 1].is_whitespace() && !after.is_some_and(|a| a == '*' || is_word(a)) {
                    found = Some(k);
                    break;
                }
                k += 1;
            }
            if let Some(k) = found {
                out.push(Span::Style("italic", i + 1, k));
                out.push(Span::Mark(i, i + 1));
                out.push(Span::Mark(k, k + 1));
                i = k + 1;
                continue;
            }
        }
        i += 1;
    }
}

/// `` `code` ``.
fn push_code(text: &[char], out: &mut Vec<Span>) {
    let mut i = 0;
    while i < text.len() {
        if text[i] == '`'
            && let Some(len) = text[i + 1..].iter().position(|c| *c == '`')
            && len > 0
        {
            let k = i + 1 + len;
            out.push(Span::Style("code", i, k + 1));
            out.push(Span::Mark(i, i + 1));
            out.push(Span::Mark(k, k + 1));
            i = k + 1;
            continue;
        }
        i += 1;
    }
}

/// `[text](target)` and `![text](target)`: the marks before the text, the
/// text, and `](target)`.
fn push_links(text: &[char], out: &mut Vec<Span>) {
    let mut i = 0;
    while i < text.len() {
        let open = if text[i] == '!' && text.get(i + 1) == Some(&'[') {
            2
        } else {
            usize::from(text[i] == '[')
        };
        if open > 0
            && let Some(len) = text[i + open..].iter().position(|c| *c == ']')
        {
            let close = i + open + len;
            if text.get(close + 1) == Some(&'(')
                && let Some(target) = text[close + 2..].iter().position(|c| *c == ')')
            {
                let end = close + 2 + target + 1;
                out.push(Span::Mark(i, i + open));
                out.push(Span::Style("link", i + open, close));
                out.push(Span::Mark(close, end));
                i = end;
                continue;
            }
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(line: &str) -> Vec<Span> {
        spans(&line.chars().collect::<Vec<_>>())
    }

    #[test]
    fn a_heading_is_styled_and_its_hashes_are_marks() {
        assert_eq!(of("## Weekend"), [Span::Style("h2", 0, 10), Span::Mark(0, 3)]);
        assert_eq!(of("#hashtag"), []);
    }

    #[test]
    fn a_done_checkbox_strikes_its_text() {
        assert_eq!(
            of("- [x] coffee"),
            [Span::Style("done", 5, 12), Span::Style("accent", 0, 5)]
        );
        assert_eq!(of("- [ ] milk"), [Span::Style("accent", 0, 5)]);
        assert_eq!(of("12. step"), [Span::Style("accent", 0, 3)]);
    }

    #[test]
    fn inline_emphasis_needs_text_against_its_marks() {
        assert_eq!(
            of("a **b** c"),
            [Span::Style("bold", 4, 5), Span::Mark(2, 4), Span::Mark(5, 7)]
        );
        assert_eq!(of("a ** b ** c"), []);
        assert_eq!(
            of("*maybe* it"),
            [Span::Style("italic", 1, 6), Span::Mark(0, 1), Span::Mark(6, 7)]
        );
        assert_eq!(of("snake_case_name"), []);
    }

    #[test]
    fn a_link_shows_its_text_and_hides_its_target() {
        assert_eq!(
            of("[the bakery](https://x)"),
            [Span::Mark(0, 1), Span::Style("link", 1, 11), Span::Mark(11, 23)]
        );
    }

    #[test]
    fn a_page_shows_the_styles_without_the_marks() {
        assert_eq!(
            markup("## Weekend"),
            r#"<span size="125%" weight="bold">Weekend</span>"#
        );
        assert_eq!(markup("a **b** <c>"), r#"a <span weight="bold">b</span> &lt;c&gt;"#);
        // Overlapping styles must not emit duplicate XML attributes (which Pango rejects).
        for sample in ["# **Title**", "> *quoted*", "> [link](https://example.com)"] {
            let out = markup(sample);
            pango::parse_markup(&out, '\0').unwrap_or_else(|e| panic!("invalid markup for {sample:?}: {out} ({e})"));
        }
    }

    #[test]
    fn rules_and_quotes_are_whole_lines() {
        assert_eq!(of("- - -"), [Span::Style("rule", 0, 5)]);
        assert_eq!(of("> bags"), [Span::Style("quote", 0, 6), Span::Style("accent", 0, 1)]);
    }

    #[test]
    fn rules_reject_short_or_mixed_prefixes_and_accept_spaced_marks() {
        assert_eq!(of("---"), [Span::Style("rule", 0, 3)]);
        assert_eq!(of(" * * * "), [Span::Style("rule", 0, 7)]);
        assert_eq!(of("__"), []);
        assert_eq!(of("-*-"), []);
        assert_eq!(of("---x"), []);
    }
}
