//! What in a note's Markdown Apple Notes can't hold: every place, with its
//! line and what to write there instead. It reads the text as a push does, so
//! what passes here a push can write, and it needs no connection.

use serde::Serialize;

use super::parse::{Unsupported, parse_note_markdown};
use super::table::{MarkdownTableBlock, find_markdown_table_blocks, match_tables};
use crate::doc::decode::is_embed_alone;
use crate::doc::embeds::OBJECT_REPLACEMENT_CHARACTER;
use crate::doc::format::FormatParagraph;

pub const TABLE_TAKEN_OUT: &str = "a table was taken out of the note, which can only be done in Notes";
const UNEVEN_ROW: &str = "this row of the table doesn't have as many cells as its first row";
const JOINED_TABLE: &str = "nothing separates this table from the text or table beside it";

/// How much of a line is quoted, in characters.
const QUOTED: usize = 60;
/// How many problems a push's refusal names.
const NAMED: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    /// The line it starts on, from 1, counted as `icloud notes show` prints
    /// the note (without the ID block at the top of the file); `None` when it
    /// is the note as a whole.
    pub line: Option<usize>,
    /// That line's start.
    pub text: String,
    pub problem: String,
    /// What to write in its place.
    pub instead: String,
}

impl Problem {
    /// One that no line is at fault for.
    pub fn of_the_note(problem: impl Into<String>) -> Self {
        Problem {
            line: None,
            text: String::new(),
            problem: problem.into(),
            instead: String::new(),
        }
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        if let Some(line) = self.line {
            write!(f, "line {line} (\"{}\"): ", self.text)?;
        }
        f.write_str(&self.problem)?;
        if !self.instead.is_empty() {
            write!(f, " - {}", self.instead)?;
        }
        Ok(())
    }
}

/// Every problem in `body`, a note's text without its frontmatter, which
/// iCloud has as `known` (empty for a new note).
pub fn check(body: &str, known: &str) -> Vec<Problem> {
    let lines: Vec<&str> = body.split('\n').collect();
    let blocks = find_markdown_table_blocks(body);
    let (text, sources) = without_tables(&lines, &blocks);
    let parsed = parse_note_markdown(&text);
    let paragraphs = parsed.as_ref().map_or(&[][..], |note| &note.paragraphs);
    let joined = joined_tables(paragraphs, &blocks);
    let mut unsupported = parsed.map_or_else(|refusal| refusal.unsupported, |_| Vec::new());
    for found in &mut unsupported {
        found.line = found.line.and_then(|line| sources.get(line - 1)).map(|line| line + 1);
    }
    match match_tables(&find_markdown_table_blocks(known), blocks) {
        Some((_, new)) => unsupported.extend(new.iter().filter_map(|block| {
            let below = lines.get(block.end_line).map_or("", |line| line.trim());
            if joined.contains(&block.start_line) {
                let line = Some(block.start_line + 1);
                Some(Unsupported::new(
                    line,
                    JOINED_TABLE,
                    "leave a blank line above and below it",
                ))
            } else if below.starts_with('|') {
                Some(Unsupported::new(
                    Some(block.end_line + 1),
                    UNEVEN_ROW,
                    "give it as many",
                ))
            } else {
                None
            }
        })),
        None => unsupported.push(Unsupported::new(None, TABLE_TAKEN_OUT, "put the table back")),
    }
    unsupported.sort_by_key(|found| found.line);
    unsupported
        .into_iter()
        .map(|found| Problem {
            text: found.line.map_or_else(String::new, |line| quoted(lines[line - 1])),
            line: found.line,
            problem: found.problem,
            instead: found.instead.to_owned(),
        })
        .collect()
}

/// The first line of each of `blocks` that is not read as a table by itself:
/// one right beside another, and one whose placeholder the text around it
/// (`paragraphs`) took in, as `---` below it makes a heading of it.
fn joined_tables(paragraphs: &[FormatParagraph], blocks: &[MarkdownTableBlock]) -> Vec<usize> {
    let embeds = paragraphs.iter().flat_map(|paragraph| {
        let count = paragraph.text.matches(OBJECT_REPLACEMENT_CHARACTER).count();
        std::iter::repeat_n(is_embed_alone(paragraph), count)
    });
    let taken_in = blocks
        .iter()
        .zip(embeds)
        .filter(|(_, alone)| !alone)
        .map(|(b, _)| b.start_line);
    let touching = blocks.windows(2).filter(|pair| pair[0].end_line == pair[1].start_line);
    taken_in
        .chain(touching.flat_map(|pair| [pair[0].start_line, pair[1].start_line]))
        .collect()
}

/// The text with one placeholder line for each table, as a push reads it, and
/// the line of `lines` each of its lines is.
fn without_tables(lines: &[&str], blocks: &[MarkdownTableBlock]) -> (String, Vec<usize>) {
    let mut text: Vec<String> = Vec::with_capacity(lines.len());
    let mut sources = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        match blocks.iter().find(|b| (b.start_line..b.end_line).contains(&index)) {
            Some(block) if block.start_line != index => continue,
            Some(block) => {
                if block.below_item {
                    text.push(String::new());
                    sources.push(index);
                }
                text.push(OBJECT_REPLACEMENT_CHARACTER.to_string());
            }
            None => text.push((*line).to_owned()),
        }
        sources.push(index);
    }
    (text.join("\n"), sources)
}

fn quoted(line: &str) -> String {
    let line = line.trim();
    match line.char_indices().nth(QUOTED) {
        Some((end, _)) => format!("{}...", &line[..end]),
        None => line.to_owned(),
    }
}

/// The problems in one line: the first few, and how many more there are.
pub fn summary(problems: &[Problem]) -> String {
    let mut named: Vec<String> = problems.iter().take(NAMED).map(Problem::to_string).collect();
    if problems.len() > NAMED {
        named.push(format!("and {} more", problems.len() - NAMED));
    }
    named.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(body: &str, known: &str) -> Vec<(Option<usize>, String)> {
        check(body, known).into_iter().map(|p| (p.line, p.problem)).collect()
    }

    #[test]
    fn every_problem_is_listed_with_its_line() {
        let body = "Title\n\n---\n\ntext\n\n#### Deep\n\n- item\n\n  > quoted\n\n<div>\nhtml\n</div>\n\n- last\n";
        assert_eq!(
            found(body, "")
                .into_iter()
                .map(|(line, problem)| format!("{} {}", line.unwrap(), problem.split_whitespace().nth(1).unwrap()))
                .collect::<Vec<_>>(),
            ["3 horizontal", "7 depth-4", "11 quote", "13 block"]
        );
        assert_eq!(check(body, "")[0].text, "---");
        assert!(check(body, "").iter().all(|p| !p.instead.is_empty()));
    }

    #[test]
    fn what_apple_notes_can_hold_passes() {
        let body = "Title\n\n## Heading\n\n- [ ] todo\n- [x] done\n  1. one\n\n> quote\n\n```\ncode\n```\n\n\
                    **bold** *it* ~~no~~ <u>under</u> `code` [link](https://example.com) ![x](https://example.com/x.png)\n";
        assert_eq!(check(body, ""), []);
        assert_eq!(check("", ""), []);
    }

    #[test]
    fn tables_pass_and_shift_no_line() {
        let table = "| A | B |\n| - | - |\n| 1 | 2 |\n";
        let body = format!("Title\n{table}after\n\n***\n");
        for known in ["", table] {
            assert_eq!(found(&body, known).iter().map(|f| f.0).collect::<Vec<_>>(), [Some(7)]);
        }
        assert_eq!(found("Title\n", table), [(None, TABLE_TAKEN_OUT.to_owned())]);
    }

    #[test]
    fn a_new_table_s_uneven_row_is_found() {
        let uneven = "| A | B |\n| - | - |\n| 1 |\n| 3 | 4 |\n";
        assert_eq!(found(uneven, ""), [(Some(3), UNEVEN_ROW.to_owned())]);
        // Below a table the note has already, such a line is its text.
        assert_eq!(found(uneven, "| A | B |\n| - | - |\n"), []);
        let loose = "A | B\n--|--\n1 | 2\n";
        assert_eq!(found(loose, "").iter().map(|f| f.0).collect::<Vec<_>>(), [Some(1)]);
    }

    #[test]
    fn a_new_table_the_text_beside_it_takes_in_is_found() {
        let table = "| A |\n| - |\n| 1 |\n";
        for (text, line) in [
            (format!("{table}---\n"), 1),
            (format!("Title\n\n{table}text\n===\n"), 3),
            (format!("two spaces  \n{table}"), 2),
            (format!("{table}| B | C |\n| - | - |\n"), 1),
        ] {
            assert_eq!(found(&text, "")[0], (Some(line), JOINED_TABLE.to_owned()), "{text:?}");
        }
        for text in [
            format!("text\n{table}text\n"),
            format!("- item\n{table}- item\n"),
            format!("> quote\n{table}"),
        ] {
            assert_eq!(found(&text, ""), [], "{text:?}");
        }
    }

    #[test]
    fn a_table_in_a_list_or_a_quote_is_found() {
        let in_list = "- item\n\n  | A | B |\n  | - | - |\n  | 1 | 2 |\n";
        assert_eq!(
            found(in_list, ""),
            [(
                Some(3),
                "a table inside a list item has no Apple Notes equivalent".to_owned()
            )]
        );
        let quoted = "> | A | B |\n> | - | - |\n> | 1 | 2 |\n";
        assert_eq!(
            found(quoted, ""),
            [(Some(1), "Apple Notes has no table inside a quote".to_owned())]
        );
    }

    #[test]
    fn a_refusal_names_the_first_few() {
        let problems = check("a\n\n---\n\n---\n\n---\n\n---\n\n---\n", "");
        assert_eq!(problems.len(), 5);
        let summary = summary(&problems);
        assert!(summary.starts_with("line 3 (\"---\"): a horizontal rule"), "{summary}");
        assert!(summary.ends_with("; and 2 more"), "{summary}");
    }

    #[test]
    fn a_long_line_is_cut_between_characters() {
        assert_eq!(quoted(&"é".repeat(80)), format!("{}...", "é".repeat(QUOTED)));
    }
}
