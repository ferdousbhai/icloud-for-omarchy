//! Markdown → format model. Originally derived from icloud-md (which uses
//! remark-parse + remark-gfm; here `markdown` (markdown-rs, a port of the
//! same micromark tokenizer) to mdast with GFM and positions).

use markdown::mdast;

use crate::doc::format::{
    FormatParagraph, InlineSpan, InlineStyle, MAX_NESTING, ParagraphKind, too_deeply_nested_reason,
    trim_trailing_whitespace,
};
use crate::js;

/// `{status: "ok", paragraphs, text}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedNoteMarkdown {
    pub paragraphs: Vec<FormatParagraph>,
    /// The paragraphs' texts joined with `\n`.
    pub text: String,
}

impl ParsedNoteMarkdown {
    /// A note's paragraphs with every `start` recomputed, and their text.
    pub fn from_paragraphs(mut paragraphs: Vec<FormatParagraph>) -> Self {
        let mut offset = 0;
        for paragraph in &mut paragraphs {
            paragraph.start = offset;
            offset += js::len16(&paragraph.text) + 1;
        }
        let text = joined_text(&paragraphs);
        ParsedNoteMarkdown { paragraphs, text }
    }
}

/// The paragraphs' texts joined with `\n`: the note's text.
pub(crate) fn joined_text(paragraphs: &[FormatParagraph]) -> String {
    paragraphs
        .iter()
        .map(|p| p.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// One thing in a note's Markdown that Apple Notes can't represent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsupported {
    /// The source line it starts on (from 1); `None` when it is the note as
    /// a whole.
    pub line: Option<usize>,
    /// What it is, as a sentence without its full stop.
    pub problem: String,
    /// What to write in its place.
    pub instead: &'static str,
}

impl Unsupported {
    pub(crate) fn new(line: Option<usize>, problem: impl Into<String>, instead: &'static str) -> Self {
        Unsupported {
            line,
            problem: problem.into(),
            instead,
        }
    }
}

/// `{status: "unsupported", reason}`: markdown Apple Notes can't represent:
/// everything in it that is (there is always something), in the note's order.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}", self.reason())]
pub struct ParseRefusal {
    pub unsupported: Vec<Unsupported>,
}

impl ParseRefusal {
    /// The first of it.
    pub fn reason(&self) -> &str {
        self.unsupported.first().map_or("", |u| &u.problem)
    }
}

fn refuse<T>(line: Option<usize>, problem: impl Into<String>, instead: &'static str) -> Result<T, ParseRefusal> {
    Err(ParseRefusal {
        unsupported: vec![Unsupported::new(line, problem, instead)],
    })
}

const FEWER_LEVELS: &str = "use fewer levels";
const PLAINER_LIST: &str = "write the list more plainly";

/// remark-parse + remark-gfm, as markdown-rs options.
fn parse_options() -> markdown::ParseOptions {
    markdown::ParseOptions::gfm()
}

/// Why `to_mdast` has no tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unparsed {
    /// Some line opens more than `MAX_MARKDOWN_NESTING` quotes and lists.
    TooNested,
    /// markdown-rs 1.0.0 panicked (a few pathological list/fence nestings), or
    /// no thread could be started to run it.
    Panicked,
    /// The tree would be deeper than `MAX_TREE_DEPTH`.
    TooDeep,
}

/// How deep a parsed tree may be: `MAX_NESTING` quotes around `MAX_NESTING`
/// nested lists (two nodes a level) and a few inline styles, with room to
/// spare. The fix-ups, the parser and the tree's own drop all recurse per
/// level, so a deeper tree never leaves `parse_bounded`.
const MAX_TREE_DEPTH: usize = 128;

/// markdown-rs tokenizes without recursing per level (10000 levels parse on a
/// 64 KiB stack), but it runs on its own generous stack all the same: nothing
/// a vault file holds may abort the process.
const PARSER_STACK_BYTES: usize = 32 << 20;

/// Reusable 32 MiB parser worker thread owned by each calling thread.
/// Avoids spawning a fresh OS thread (32 MiB stack mmap/munmap) per markdown parse
/// while still isolating `markdown-rs` panics and deep recursion off the caller's stack.
struct ParserWorker {
    tx: Option<std::sync::mpsc::SyncSender<String>>,
    rx: std::sync::mpsc::Receiver<Result<mdast::Node, Unparsed>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl ParserWorker {
    fn spawn() -> Result<Self, Unparsed> {
        let (req_tx, req_rx) = std::sync::mpsc::sync_channel::<String>(0);
        let (resp_tx, resp_rx) = std::sync::mpsc::sync_channel::<Result<mdast::Node, Unparsed>>(0);
        let handle = std::thread::Builder::new()
            .name("md-parse".into())
            .stack_size(PARSER_STACK_BYTES)
            .spawn(move || {
                while let Ok(source) = req_rx.recv() {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let root =
                            markdown::to_mdast(&source, &parse_options()).expect("markdown without MDX always parses");
                        if exceeds_depth(&root, MAX_TREE_DEPTH) {
                            dismantle(root);
                            return Err(Unparsed::TooDeep);
                        }
                        Ok(root)
                    }))
                    .unwrap_or(Err(Unparsed::Panicked));
                    if resp_tx.send(result).is_err() {
                        break;
                    }
                }
            })
            .map_err(|_| Unparsed::Panicked)?;
        Ok(ParserWorker {
            tx: Some(req_tx),
            rx: resp_rx,
            handle: Some(handle),
        })
    }

    fn parse(&self, source: String) -> Option<Result<mdast::Node, Unparsed>> {
        self.tx.as_ref()?.send(source).ok()?;
        self.rx.recv().ok()
    }
}

impl Drop for ParserWorker {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

thread_local! {
    static PARSER_WORKER: std::cell::RefCell<Option<ParserWorker>> = const { std::cell::RefCell::new(None) };
}

/// markdown-rs's tree for `source`, refused where it panics or nests deeper
/// than `MAX_TREE_DEPTH`.
pub(crate) fn parse_bounded(source: &str) -> Result<mdast::Node, Unparsed> {
    PARSER_WORKER.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = Some(ParserWorker::spawn()?);
        }
        match slot.as_ref().and_then(|w| w.parse(source.to_owned())) {
            Some(result) => result,
            None => {
                *slot = None;
                Err(Unparsed::Panicked)
            }
        }
    })
}

/// Whether `root` has a node more than `limit` levels down, without recursing.
fn exceeds_depth(root: &mdast::Node, limit: usize) -> bool {
    let mut pending = vec![(root, 1)];
    while let Some((node, depth)) = pending.pop() {
        if depth > limit {
            return true;
        }
        pending.extend(node.children().into_iter().flatten().map(|child| (child, depth + 1)));
    }
    false
}

/// Drop `root` a node at a time: dropping it whole recurses per level.
fn dismantle(root: mdast::Node) {
    let mut pending = vec![root];
    while let Some(mut node) = pending.pop() {
        if let Some(children) = node.children_mut() {
            pending.append(children);
        }
    }
}

/// The mdast tree remark would build for `source`, refused where `source`
/// nests too deeply to parse safely or markdown-rs panics.
pub(crate) fn to_mdast(source: &str) -> Result<mdast::Node, Unparsed> {
    if too_deeply_nested(source) {
        return Err(Unparsed::TooNested);
    }
    let mut root = parse_bounded(source)?;
    super::mdast_fix::fix_tree(&mut root, source);
    Ok(root)
}

/// The mdast `type` of a markdown-rs node.
fn node_type(node: &mdast::Node) -> &'static str {
    use mdast::Node as N;
    match node {
        N::Root(_) => "root",
        N::Blockquote(_) => "blockquote",
        N::FootnoteDefinition(_) => "footnoteDefinition",
        N::MdxJsxFlowElement(_) => "mdxJsxFlowElement",
        N::List(_) => "list",
        N::MdxjsEsm(_) => "mdxjsEsm",
        N::Toml(_) => "toml",
        N::Yaml(_) => "yaml",
        N::Break(_) => "break",
        N::InlineCode(_) => "inlineCode",
        N::InlineMath(_) => "inlineMath",
        N::Delete(_) => "delete",
        N::Emphasis(_) => "emphasis",
        N::MdxTextExpression(_) => "mdxTextExpression",
        N::FootnoteReference(_) => "footnoteReference",
        N::Html(_) => "html",
        N::Image(_) => "image",
        N::ImageReference(_) => "imageReference",
        N::MdxJsxTextElement(_) => "mdxJsxTextElement",
        N::Link(_) => "link",
        N::LinkReference(_) => "linkReference",
        N::Strong(_) => "strong",
        N::Text(_) => "text",
        N::Code(_) => "code",
        N::Math(_) => "math",
        N::MdxFlowExpression(_) => "mdxFlowExpression",
        N::Heading(_) => "heading",
        N::Table(_) => "table",
        N::ThematicBreak(_) => "thematicBreak",
        N::TableRow(_) => "tableRow",
        N::TableCell(_) => "tableCell",
        N::ListItem(_) => "listItem",
        N::Definition(_) => "definition",
        N::Paragraph(_) => "paragraph",
    }
}

/// `nodeLines`: 1-based inclusive source lines.
fn node_lines(node: &mdast::Node) -> (usize, usize) {
    let position = node
        .position()
        .unwrap_or_else(|| panic!("markdown {} node is missing its source position", node_type(node)));
    (position.start.line, position.end.line)
}

/// `markdown`'s lines as markdown-rs numbers them: `\r\n`, a lone `\r` and
/// `\n` each end one.
fn source_lines(markdown: &str) -> Vec<&str> {
    let bytes = markdown.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0;
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'\n' => {
                lines.push(&markdown[start..at]);
                at += 1;
            }
            b'\r' => {
                lines.push(&markdown[start..at]);
                at += if bytes.get(at + 1) == Some(&b'\n') { 2 } else { 1 };
            }
            _ => {
                at += 1;
                continue;
            }
        }
        start = at;
    }
    lines.push(&markdown[start..]);
    lines
}

/// How deep a line's quotes and lists may nest. markdown-rs recurses once per
/// level (thousands overflow the stack) and slows quadratically with depth;
/// rendered notes stay well below it (`MAX_NESTING` of each, plus indentation).
const MAX_MARKDOWN_NESTING: usize = 64;

/// Whether some line opens more than `MAX_MARKDOWN_NESTING` containers: its
/// leading `>` and list markers, plus its indentation counted as a list level
/// per two columns. Lines of a fenced code block opened outside any container
/// are code, however they start: such a fence runs to its closing fence or
/// the end of the note, so skipping them hides no nesting.
fn too_deeply_nested(markdown: &str) -> bool {
    too_deeply_nested_line(markdown).is_some()
}

/// The first such line (from 1).
fn too_deeply_nested_line(markdown: &str) -> Option<usize> {
    let mut fence: Option<(u8, usize)> = None;
    let nested = source_lines(markdown).iter().position(|line| {
        if let Some((marker, length)) = fence {
            if top_level_fence(line).is_some_and(|(m, l, info)| m == marker && l >= length && info.trim().is_empty()) {
                fence = None;
            }
            return false;
        }
        if let Some((marker, length, info)) = top_level_fence(line)
            && !(marker == b'`' && info.contains('`'))
        {
            fence = Some((marker, length));
            return false;
        }
        let bytes = line.as_bytes();
        let (mut at, mut columns, mut markers) = (0, 0, 0);
        loop {
            let marker_end = match bytes.get(at) {
                Some(b' ') => {
                    columns += 1;
                    at += 1;
                    continue;
                }
                Some(b'\t') => {
                    columns += 4;
                    at += 1;
                    continue;
                }
                Some(b'>') => at + 1,
                Some(b'-' | b'*' | b'+') => at + 1,
                Some(b'0'..=b'9') => {
                    let digits = bytes[at..].iter().take_while(|b| b.is_ascii_digit()).count();
                    match bytes.get(at + digits) {
                        Some(b'.' | b')') => at + digits + 1,
                        _ => break,
                    }
                }
                _ => break,
            };
            if bytes[at] != b'>' && !matches!(bytes.get(marker_end), None | Some(b' ' | b'\t')) {
                break;
            }
            markers += 1;
            at = marker_end;
        }
        markers > 0 && markers + columns / 2 > MAX_MARKDOWN_NESTING
    });
    nested.map(|index| index + 1)
}

/// `line` as a code fence outside any container: up to three spaces, then
/// three or more backticks or tildes. Its marker, length and the rest.
fn top_level_fence(line: &str) -> Option<(u8, usize, &str)> {
    let rest = line.trim_start_matches(' ');
    if line.len() - rest.len() > 3 {
        return None;
    }
    let marker = *rest.as_bytes().first().filter(|b| matches!(b, b'`' | b'~'))?;
    let length = rest.bytes().take_while(|&b| b == marker).count();
    (length >= 3).then(|| (marker, length, &rest[length..]))
}

/// `parseNoteMarkdown`.
pub fn parse_note_markdown(markdown: &str) -> Result<ParsedNoteMarkdown, ParseRefusal> {
    read_note_lines(markdown, false).map(|(parsed, _)| parsed)
}

/// What a note's Markdown reads as, and what each of its source lines gave
/// (before blank lines are read as empty lines). `legacy`: as Markdown
/// spelling 1 read it (`md::spelling`): every line of a paragraph a line of
/// the note at its own quote markers, no line break kept inside one, no
/// separator lines.
pub(crate) fn read_note_lines(
    markdown: &str,
    legacy: bool,
) -> Result<(ParsedNoteMarkdown, Vec<LineOutput>), ParseRefusal> {
    let lines = source_lines(markdown);
    let root = match to_mdast(markdown) {
        Ok(root) => root,
        Err(Unparsed::TooNested) => {
            return refuse(
                too_deeply_nested_line(markdown),
                too_deeply_nested_reason(),
                FEWER_LEVELS,
            );
        }
        Err(Unparsed::TooDeep) => {
            return refuse(
                None,
                "the note nests its Markdown (quotes, lists, emphasis or links) too deeply to read",
                FEWER_LEVELS,
            );
        }
        Err(Unparsed::Panicked) => {
            return refuse(
                None,
                "the markdown parser couldn't read this note's list structure",
                PLAINER_LIST,
            );
        }
    };
    let mut parser = Parser {
        source: markdown,
        lines: &lines,
        line_output: vec![LineOutput::Untouched; lines.len()],
        unsupported: Vec::new(),
        continued_ends: vec![None; lines.len() + 1],
        body_starts: Vec::new(),
        legacy,
    };
    for child in root.children().map(Vec::as_slice).unwrap_or(&[]) {
        parser.walk_block(child, 0);
    }
    if !legacy {
        parser.mark_separators();
    }
    let paragraphs = parser.sweep();
    if !parser.unsupported.is_empty() {
        let mut unsupported = parser.unsupported;
        unsupported.sort_by_key(|u| u.line);
        return Err(ParseRefusal { unsupported });
    }
    let parsed = ParsedNoteMarkdown::from_paragraphs(paragraphs.iter().map(trim_trailing_whitespace).collect());
    Ok((parsed, parser.line_output))
}

#[derive(Debug, Clone)]
enum Piece {
    Text(String, InlineStyle),
    /// A line ending inside a paragraph.
    LineBreak(LineBreak),
}

#[derive(Debug, Clone)]
struct LineBreak {
    /// The style around it.
    style: InlineStyle,
    /// A hard line break (`\` or two spaces before the line ending), not a
    /// soft one.
    hard: bool,
}

/// A line break inside a paragraph of a note (Notes' Shift-Return): a line
/// separator, U+2028; a line feed would end the paragraph. Markdown spells
/// it as a line break in a list item's paragraph, a hard line break in body
/// text; a heading holds it as the character.
pub const LINE_BREAK: char = '\u{2028}';

#[derive(Debug, Clone)]
struct Seed {
    kind: ParagraphKind,
    indent: i32,
    done: Option<bool>,
    start_number: u32,
}

const BODY_SEED: Seed = Seed {
    kind: ParagraphKind::Body,
    indent: 0,
    done: None,
    start_number: 0,
};

const MONOSPACED_SEED: Seed = Seed {
    kind: ParagraphKind::Monospaced,
    ..BODY_SEED
};

/// What a source line gave.
#[derive(Debug, Clone)]
pub(crate) enum LineOutput {
    /// Nothing (a blank line, read as an empty line of the note).
    Untouched,
    Syntax,
    Paragraphs(Vec<FormatParagraph>),
}

struct Parser<'a> {
    source: &'a str,
    lines: &'a [&'a str],
    line_output: Vec<LineOutput>,
    /// What Apple Notes can't represent, as it is met: the note is refused,
    /// and read to its end all the same for the rest of it.
    unsupported: Vec<Unsupported>,
    /// By line number: where a list item's content ends (its quote level,
    /// `true`), or a quoted paragraph outside any list does (`false`). A line
    /// of text right below either would be more of it (a lazy continuation).
    continued_ends: Vec<Option<(u32, bool)>>,
    /// Where each paragraph outside any list starts, and its quote level.
    body_starts: Vec<(usize, u32)>,
    /// Read as Markdown spelling 1 did ([`read_note_lines`]).
    legacy: bool,
}

impl Parser<'_> {
    /// `node` can't be represented: nothing in it is read.
    fn cannot(&mut self, node: &mdast::Node, problem: impl Into<String>, instead: &'static str) {
        let (start, end) = node_lines(node);
        self.unsupported.push(Unsupported::new(Some(start), problem, instead));
        for line in start..=end {
            self.mark_syntax(line);
        }
    }

    fn sweep(&mut self) -> Vec<FormatParagraph> {
        let mut out = Vec::new();
        for (index, recorded) in self.line_output.iter().enumerate() {
            match recorded {
                LineOutput::Syntax => {}
                LineOutput::Paragraphs(paragraphs) => out.extend(paragraphs.iter().cloned()),
                LineOutput::Untouched => {
                    let raw = self.lines[index];
                    if !js::trim(strip_quote_markers(raw)).is_empty() {
                        // All of it a list marker: an item that holds only
                        // a nested list.
                        let marker = js::trim(strip_quote_markers(raw)).trim_end_matches(['.', ')']);
                        let marker = matches!(marker, "-" | "*" | "+") || marker.bytes().all(|b| b.is_ascii_digit());
                        let (problem, instead) = if marker {
                            ("a list item without text can't hold a list", "give the item some text")
                        } else {
                            ("nothing in Apple Notes is like this line", "write it as plain text")
                        };
                        self.unsupported
                            .push(Unsupported::new(Some(index + 1), problem, instead));
                        continue;
                    }
                    out.push(make_paragraph(
                        &BODY_SEED,
                        count_quote_markers(raw) as u32,
                        String::new(),
                        Vec::new(),
                    ));
                }
            }
        }
        out
    }

    /// The separator lines. A paragraph of text right below a list item, or
    /// right below a quoted paragraph and quoted less, would be more of that
    /// item or quote to Markdown, so it is written a blank line below it
    /// (with the paragraph's own quote markers), and that blank line is no
    /// line of the note: of the blank lines between them, the last, when it
    /// has the paragraph's quote markers.
    fn mark_separators(&mut self) {
        let blank = |parser: &Self, line: usize| {
            matches!(parser.line_output[line - 1], LineOutput::Untouched)
                && js::trim(strip_quote_markers(parser.lines[line - 1])).is_empty()
        };
        for (start, level) in std::mem::take(&mut self.body_starts) {
            let separator = start - 1;
            if separator == 0
                || !blank(self, separator)
                || count_quote_markers(self.lines[separator - 1]) != level as usize
            {
                continue;
            }
            let mut above = separator - 1;
            while above > 0 && blank(self, above) {
                above -= 1;
            }
            let continued = match self.continued_ends.get(above).copied().flatten() {
                Some((quoted, true)) => quoted >= level,
                Some((quoted, false)) => quoted > level,
                None => false,
            };
            if continued {
                self.mark_syntax(separator);
            }
        }
    }

    fn slot(&mut self, line_number: usize) -> Option<&mut LineOutput> {
        let slot = line_number
            .checked_sub(1)
            .and_then(|index| self.line_output.get_mut(index));
        // A node line past `lines` (the two disagreeing on a line ending):
        // refused, once, rather than guessed at.
        if slot.is_none() && self.unsupported.iter().all(|u| u.line.is_some()) {
            self.unsupported.push(Unsupported::new(
                None,
                format!("line {line_number} couldn't be matched to the note's source lines"),
                "end every line the same way",
            ));
        }
        slot
    }

    fn record(&mut self, line_number: usize, paragraph: FormatParagraph) {
        let Some(slot) = self.slot(line_number) else { return };
        match slot {
            LineOutput::Paragraphs(existing) => existing.push(paragraph),
            _ => *slot = LineOutput::Paragraphs(vec![paragraph]),
        }
    }

    fn mark_syntax(&mut self, line_number: usize) {
        let Some(slot) = self.slot(line_number) else { return };
        if matches!(slot, LineOutput::Untouched) {
            *slot = LineOutput::Syntax;
        }
    }

    fn walk_block(&mut self, node: &mdast::Node, block_quote_level: u32) {
        use mdast::Node as N;
        match node {
            N::Paragraph(p) => {
                let (start, end) = node_lines(node);
                self.body_starts.push((start, block_quote_level));
                if block_quote_level > 0
                    && let Some(slot) = self.continued_ends.get_mut(end)
                {
                    *slot = Some((block_quote_level, false));
                }
                self.record_paragraph_lines(node, &p.children, block_quote_level, &BODY_SEED, None, false);
            }
            N::Heading(h) => self.record_heading(node, h, block_quote_level),
            N::Code(code) => self.record_code(&code.value, node_lines(node), block_quote_level),
            N::Blockquote(_) if block_quote_level >= MAX_NESTING => {
                self.cannot(node, too_deeply_nested_reason(), FEWER_LEVELS);
            }
            N::Blockquote(quote) => {
                for child in &quote.children {
                    self.walk_block(child, block_quote_level + 1);
                }
            }
            N::List(list) => self.walk_list(list, block_quote_level, 0),
            N::Table(_) if block_quote_level > 0 => self.cannot(
                node,
                "Apple Notes has no table inside a quote",
                "take the table out of the quote (no > before its lines)",
            ),
            N::Table(_) => self.cannot(
                node,
                "a markdown table doesn't correspond to any table in this note",
                "write its rows as a list",
            ),
            other => {
                let (what, instead) = no_equivalent(other);
                self.cannot(node, format!("{what} has no Apple Notes equivalent"), instead);
            }
        }
    }

    fn record_heading(&mut self, node: &mdast::Node, heading: &mdast::Heading, block_quote_level: u32) {
        let kind = match heading.depth {
            1 => ParagraphKind::Title,
            2 => ParagraphKind::Heading,
            3 => ParagraphKind::Subheading,
            depth => {
                return self.cannot(
                    node,
                    format!(
                        "a depth-{depth} heading has no Apple Notes equivalent (only # through ### map to Title/Heading/Subheading)"
                    ),
                    "write it as a ### heading, or as a line of **bold** text",
                );
            }
        };
        let mut underline = 0;
        let pieces = self.flatten_inline(&heading.children, &InlineStyle::PLAIN, &mut underline);
        let joined: Vec<Piece> = pieces
            .into_iter()
            .map(|piece| match piece {
                Piece::LineBreak(_) => Piece::Text(" ".into(), InlineStyle::PLAIN),
                other => other,
            })
            .collect();
        let (text, spans) = line_from_pieces(&joined);
        let (start, end) = node_lines(node);
        let seed = Seed { kind, ..BODY_SEED };
        self.record(start, make_paragraph(&seed, block_quote_level, text, spans));
        for line in start + 1..=end {
            self.mark_syntax(line);
        }
    }

    fn record_code(&mut self, value: &str, (start, end): (usize, usize), block_quote_level: u32) {
        let content_lines: Vec<&str> = value.split('\n').collect();
        let source_span = end - start + 1;
        let fenced = source_span > content_lines.len();
        let content_start = if fenced { start + 1 } else { start };
        for line in start..=end {
            self.mark_syntax(line);
        }
        for (i, line) in content_lines.iter().enumerate() {
            self.record(
                content_start + i,
                make_paragraph(&MONOSPACED_SEED, block_quote_level, line.to_string(), Vec::new()),
            );
        }
    }

    fn walk_list(&mut self, list: &mdast::List, block_quote_level: u32, indent: i32) {
        for (item_index, item_node) in list.children.iter().enumerate() {
            let mdast::Node::ListItem(item) = item_node else {
                continue;
            };
            let checked = item.checked;
            let (item_start, _) = node_lines(item_node);
            let item_end = content_end_line(item_node);
            if let Some(slot) = self.continued_ends.get_mut(item_end) {
                *slot = Some((block_quote_level, true));
            }

            if checked.is_none() && !list.ordered && !matches!(item.children.first(), Some(mdast::Node::List(_))) {
                let line = self.lines.get(item_start - 1).copied().unwrap_or("");
                if let Some(done) = empty_todo_line(line)
                    && item_end == item_start
                {
                    let seed = Seed {
                        kind: ParagraphKind::TodoList,
                        indent,
                        done: Some(done),
                        start_number: 0,
                    };
                    self.record(
                        item_start,
                        make_paragraph(&seed, block_quote_level, String::new(), Vec::new()),
                    );
                    continue;
                }
            }

            let kind = if checked.is_some() {
                ParagraphKind::TodoList
            } else if list.ordered {
                ParagraphKind::NumberedList
            } else {
                ParagraphKind::BulletList
            };
            let list_start = list.start.unwrap_or(1);
            let seed = Seed {
                kind,
                indent,
                done: checked,
                start_number: if item_index == 0 && list.ordered && list_start != 1 {
                    list_start
                } else {
                    0
                },
            };

            if item.children.is_empty() {
                self.record(
                    item_start,
                    make_paragraph(&seed, block_quote_level, String::new(), Vec::new()),
                );
                continue;
            }
            let mut first_paragraph_seen = false;
            for (child_index, child) in item.children.iter().enumerate() {
                match child {
                    mdast::Node::Paragraph(p) => {
                        // remark starts a task item's paragraph at its check
                        // (`[x]` then a line ending puts the text on the next
                        // line); markdown-rs at the text.
                        let start_line = (checked.is_some() && child_index == 0)
                            .then(|| task_check_line(self.source, child))
                            .flatten();
                        // The item's own paragraph is one line of the note,
                        // its line breaks inside it; one after a blank line
                        // is body text.
                        let (seed, joined) = if first_paragraph_seen {
                            (&BODY_SEED, false)
                        } else {
                            (&seed, true)
                        };
                        self.record_paragraph_lines(child, &p.children, block_quote_level, seed, start_line, joined);
                        first_paragraph_seen = true;
                    }
                    mdast::Node::List(_) if indent >= MAX_NESTING as i32 => {
                        self.cannot(child, too_deeply_nested_reason(), FEWER_LEVELS);
                    }
                    mdast::Node::List(nested) => self.walk_list(nested, block_quote_level, indent + 1),
                    other => {
                        let (what, instead) = not_in_a_list(other);
                        self.cannot(
                            child,
                            format!("{what} inside a list item has no Apple Notes equivalent"),
                            instead,
                        );
                    }
                }
            }
        }
    }

    fn record_paragraph_lines(
        &mut self,
        node: &mdast::Node,
        children: &[mdast::Node],
        block_quote_level: u32,
        seed: &Seed,
        start_line: Option<usize>,
        joined: bool,
    ) {
        let mut underline = 0;
        let pieces = self.flatten_inline(children, &InlineStyle::PLAIN, &mut underline);
        let mut piece_lines: Vec<Vec<Piece>> = vec![Vec::new()];
        let mut breaks: Vec<LineBreak> = Vec::new();
        for piece in pieces {
            match piece {
                Piece::LineBreak(line_break) => {
                    piece_lines.push(Vec::new());
                    breaks.push(line_break);
                }
                other => piece_lines.last_mut().unwrap().push(other),
            }
        }
        let (start, end) = node_lines(node);
        let start = start_line.unwrap_or(start);
        let source_line_count = end - start + 1;
        let positions_reliable = piece_lines.len() == source_line_count;

        for (line_index, line_pieces) in piece_lines.iter_mut().enumerate() {
            // markdown-rs keeps a continuation line's leading whitespace
            // when it holds a tab; micromark strips it.
            if line_index > 0
                && positions_reliable
                && let Some(raw) = self.lines.get(start + line_index - 1)
                && strip_quote_markers(raw).trim_start_matches(' ').starts_with('\t')
                && let Some(Piece::Text(text, _)) = line_pieces.first_mut()
            {
                *text = text.trim_start_matches([' ', '\t']).to_string();
            }
        }
        // A line break kept inside a line of the note ([`LINE_BREAK`]): any
        // in a list item's paragraph (`joined`), a hard one (`\` or two
        // spaces before the line ending) in body text. Each other line is a
        // line of the note at the paragraph's quote level, a lazy one too
        // (`> a` then `b`). The legacy reading (spelling 1) kept none.
        let legacy = self.legacy;
        let kept = |index: usize| !legacy && (joined || breaks[index].hard);
        let mut note_lines: Vec<(usize, Vec<Piece>)> = Vec::new();
        for (line_index, pieces) in piece_lines.into_iter().enumerate() {
            match note_lines.last_mut() {
                Some((_, line)) if kept(line_index - 1) => {
                    line.push(Piece::Text(
                        LINE_BREAK.to_string(),
                        breaks[line_index - 1].style.clone(),
                    ));
                    line.extend(pieces);
                }
                _ => note_lines.push((line_index, pieces)),
            }
        }
        let piece_line_count = breaks.len() + 1;
        for (line_index, line_pieces) in &note_lines {
            let (text, spans) = line_from_pieces(line_pieces);
            let source_line = start + line_index.min(&(source_line_count - 1));
            let (seed, level) = if *line_index == 0 {
                (seed, block_quote_level)
            } else if self.legacy && positions_reliable {
                let raw = self.lines.get(source_line - 1).copied().unwrap_or("");
                (&BODY_SEED, count_quote_markers(raw) as u32)
            } else {
                (&BODY_SEED, block_quote_level)
            };
            self.record(source_line, make_paragraph(seed, level, text, spans));
        }
        if !self.legacy && joined {
            for line in start + 1..=end {
                self.mark_syntax(line);
            }
        } else if positions_reliable {
            for index in (1..piece_line_count).filter(|&i| kept(i - 1)) {
                self.mark_syntax(start + index);
            }
        }
        // A lone `\r` ends a source line but stays inside the text, so the
        // lines it opens are already held by the paragraphs above.
        let lone_crs = node.position().map_or(0, |p| {
            let bytes = self
                .source
                .as_bytes()
                .get(p.start.offset..p.end.offset)
                .unwrap_or_default();
            (0..bytes.len())
                .filter(|&i| bytes[i] == b'\r' && bytes.get(i + 1) != Some(&b'\n'))
                .count()
        });
        let covered = start + piece_line_count;
        for line in covered..(covered + lone_crs).min(end + 1) {
            self.mark_syntax(line);
        }
    }

    fn flatten_inline(&mut self, children: &[mdast::Node], style: &InlineStyle, underline: &mut usize) -> Vec<Piece> {
        use mdast::Node as N;
        let with_underline = |style: &InlineStyle, underline: usize| InlineStyle {
            underline: underline > 0,
            ..style.clone()
        };
        let mut out = Vec::new();
        for child in children {
            match child {
                N::Text(text) => {
                    for (i, part) in text.value.split('\n').enumerate() {
                        if i > 0 {
                            out.push(Piece::LineBreak(LineBreak {
                                style: with_underline(style, *underline),
                                hard: false,
                            }));
                        }
                        if !part.is_empty() {
                            out.push(Piece::Text(part.to_string(), with_underline(style, *underline)));
                        }
                    }
                }
                N::Strong(node) => out.extend(self.flatten_inline(
                    &node.children,
                    &InlineStyle {
                        bold: true,
                        ..style.clone()
                    },
                    underline,
                )),
                N::Emphasis(node) => out.extend(self.flatten_inline(
                    &node.children,
                    &InlineStyle {
                        italic: true,
                        ..style.clone()
                    },
                    underline,
                )),
                N::Delete(node) => out.extend(self.flatten_inline(
                    &node.children,
                    &InlineStyle {
                        strikethrough: true,
                        ..style.clone()
                    },
                    underline,
                )),
                N::Link(link) => {
                    let syntax = child
                        .position()
                        .and_then(|p| self.source.as_bytes().get(p.start.offset).copied());
                    let explicit = syntax == Some(b'[') || syntax == Some(b'<');
                    let inner = if explicit {
                        InlineStyle {
                            link: link.url.clone(),
                            ..style.clone()
                        }
                    } else {
                        style.clone()
                    };
                    out.extend(self.flatten_inline(&link.children, &inner, underline));
                }
                N::Html(html) => {
                    if html.value.eq_ignore_ascii_case("<u>") {
                        *underline += 1;
                    } else if html.value.eq_ignore_ascii_case("</u>") {
                        *underline = underline.saturating_sub(1);
                    } else {
                        out.push(Piece::Text(html.value.clone(), with_underline(style, *underline)));
                    }
                }
                N::Break(_) => out.push(Piece::LineBreak(LineBreak {
                    style: with_underline(style, *underline),
                    hard: true,
                })),
                other => {
                    let raw = other
                        .position()
                        .and_then(|p| self.source.get(p.start.offset..p.end.offset));
                    match raw {
                        Some(raw) => out.push(Piece::Text(raw.to_string(), with_underline(style, *underline))),
                        None => self.unsupported.push(Unsupported::new(
                            None,
                            format!(
                                "inline markdown construct \"{}\" has no Apple Notes equivalent",
                                node_type(other)
                            ),
                            "write it as plain text",
                        )),
                    }
                }
            }
        }
        out
    }
}

/// What a block Apple Notes has nothing like is called, and what to write in
/// its place.
fn no_equivalent(node: &mdast::Node) -> (&'static str, &'static str) {
    use mdast::Node as N;
    match node {
        N::ThematicBreak(_) => ("a horizontal rule", "leave a blank line"),
        N::Html(_) => (
            "a block of HTML",
            "write it in Markdown, or put it in a code block to show the HTML itself (only <u>, inside a line of text, \
             is read)",
        ),
        N::Definition(_) => (
            "a link definition ([name]: address)",
            "write the address where the link is: [text](address)",
        ),
        N::FootnoteDefinition(_) => ("a footnote", "write it in the text, or as a list at the end"),
        _ => ("this block", "write it as plain text"),
    }
}

/// [`no_equivalent`] for what Apple Notes has, but not inside a list item.
fn not_in_a_list(node: &mdast::Node) -> (&'static str, &'static str) {
    use mdast::Node as N;
    const BELOW: &str = "put it below the list, not indented";
    match node {
        N::Table(_) => ("a table", BELOW),
        N::Code(_) => ("a code block", BELOW),
        N::Blockquote(_) => ("a quote", BELOW),
        N::Heading(_) => ("a heading", "write it as **bold** text"),
        other => no_equivalent(other),
    }
}

/// The last source line of a list item's content: remark ends items at
/// their last non-blank line, markdown-rs runs them over trailing blank
/// lines.
fn content_end_line(node: &mdast::Node) -> usize {
    match node.children().and_then(|c| c.last()) {
        Some(last) if matches!(node, mdast::Node::ListItem(_) | mdast::Node::List(_)) => content_end_line(last),
        _ if matches!(node, mdast::Node::ListItem(_)) => node_lines(node).0,
        _ => node_lines(node).1,
    }
}

/// For a task item's first paragraph whose text starts on the line after
/// the check (`- [x]` + line ending): the check's line.
fn task_check_line(source: &str, paragraph: &mdast::Node) -> Option<usize> {
    let position = paragraph.position()?;
    let before = source[..position.start.offset].trim_end_matches([' ', '\t']);
    let before = before
        .strip_suffix('\n')
        .map(|b| b.strip_suffix('\r').unwrap_or(b))
        .or_else(|| before.strip_suffix('\r'))?;
    let line = before.rsplit(['\n', '\r']).next().unwrap_or(before);
    let trimmed = line.trim_end_matches([' ', '\t']);
    (trimmed.ends_with("[x]") || trimmed.ends_with("[X]") || trimmed.ends_with("[ ]")).then(|| position.start.line - 1)
}

/// `/^[ \t>]*(?:[-*+][ \t]+)+\[([ xX])\][ \t]*$/` → `done`: the line of an
/// empty checklist item, the innermost of the items opened on it (an item
/// nested under items that hold nothing else, `- - [ ]`, is one deeper).
fn empty_todo_line(line: &str) -> Option<bool> {
    let mut rest = line.trim_start_matches([' ', '\t', '>']);
    let mut markers = 0;
    while let Some(after_marker) = rest.strip_prefix(['-', '*', '+']) {
        let after_space = after_marker.trim_start_matches([' ', '\t']);
        if after_space.len() == after_marker.len() {
            return None;
        }
        rest = after_space;
        markers += 1;
    }
    if markers == 0 {
        return None;
    }
    let inner = rest.strip_prefix('[')?;
    let mark = inner.chars().next()?;
    if !matches!(mark, ' ' | 'x' | 'X') {
        return None;
    }
    let tail = inner[1..].strip_prefix(']')?;
    if !tail.trim_start_matches([' ', '\t']).is_empty() {
        return None;
    }
    Some(mark != ' ')
}

fn make_paragraph(seed: &Seed, block_quote_level: u32, text: String, spans: Vec<InlineSpan>) -> FormatParagraph {
    FormatParagraph {
        kind: seed.kind,
        indent: seed.indent,
        block_quote_level,
        done: seed.done,
        start_number: seed.start_number,
        text,
        spans,
        start: 0,
    }
}

fn line_from_pieces(pieces: &[Piece]) -> (String, Vec<InlineSpan>) {
    let mut text = String::new();
    let mut spans: Vec<InlineSpan> = Vec::new();
    for piece in pieces {
        let Piece::Text(value, style) = piece else { continue };
        text.push_str(value);
        let length = js::len16(value);
        match spans.last_mut() {
            Some(previous) if previous.style == *style => previous.length += length,
            _ => spans.push(InlineSpan {
                style: style.clone(),
                length,
            }),
        }
    }
    (text, spans)
}

/// `countQuoteMarkers`.
pub fn count_quote_markers(raw_line: &str) -> usize {
    split_quote_markers(raw_line).0
}

fn strip_quote_markers(raw_line: &str) -> &str {
    split_quote_markers(raw_line).1
}

/// A line's leading quote markers (each up to three spaces, `>`, and one
/// optional space): how many, and what follows them.
pub(crate) fn split_quote_markers(raw_line: &str) -> (usize, &str) {
    let bytes = raw_line.as_bytes();
    let mut count = 0;
    let mut at = 0;
    loop {
        let mut spaces = 0;
        while spaces < 3 && bytes.get(at + spaces) == Some(&b' ') {
            spaces += 1;
        }
        if bytes.get(at + spaces) != Some(&b'>') {
            return (count, &raw_line[at..]);
        }
        at += spaces + 1;
        count += 1;
        if bytes.get(at) == Some(&b' ') {
            at += 1;
        }
    }
}
