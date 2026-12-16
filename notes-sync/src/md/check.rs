//! What in a note's Markdown Apple Notes can't hold: every place, with its
//! line and what to write there instead. It reads the text as a push does, so
//! what passes here a push can write, and it needs no connection.

use serde::Serialize;

use super::parse::{Unsupported, parse_note_markdown};
use super::table::{MarkdownTableBlock, find_markdown_table_blocks};
use crate::doc::embeds::OBJECT_REPLACEMENT_CHARACTER;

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

/// Every problem in `body`, a note's text without its frontmatter. `tables`:
/// how many tables the note has in iCloud.
pub fn check(body: &str, tables: usize) -> Vec<Problem> {
    let lines: Vec<&str> = body.split('\n').collect();
    let blocks = find_markdown_table_blocks(body);
    let (text, sources) = without_tables(&lines, &blocks);
    let mut unsupported = parse_note_markdown(&text).map_or_else(|refusal| refusal.unsupported, |_| Vec::new());
    for found in &mut unsupported {
        found.line = found.line.and_then(|line| sources.get(line - 1)).map(|line| line + 1);
    }
    unsupported.extend(blocks.iter().skip(tables).map(|block| {
        Unsupported::new(
            Some(block.start_line + 1),
            "a table can't be added to a note from here",
            "write its rows as a list, or add the table in Notes",
        )
    }));
    if blocks.len() < tables {
        unsupported.push(Unsupported::new(
            None,
            "a table was taken out of the note, which can only be done in Notes",
            "put the table back",
        ));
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

/// The text with one placeholder line for each table, as a push reads it, and
/// the line of `lines` each of its lines is.
fn without_tables(lines: &[&str], blocks: &[MarkdownTableBlock]) -> (String, Vec<usize>) {
    let mut text: Vec<String> = Vec::with_capacity(lines.len());
    let mut sources = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        match blocks.iter().find(|b| (b.start_line..b.end_line).contains(&index)) {
            Some(block) if block.start_line != index => continue,
            Some(_) => text.push(OBJECT_REPLACEMENT_CHARACTER.to_string()),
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

    fn found(body: &str, tables: usize) -> Vec<(Option<usize>, String)> {
        check(body, tables).into_iter().map(|p| (p.line, p.problem)).collect()
    }

    #[test]
    fn every_problem_is_listed_with_its_line() {
        let body = "Title\n\n---\n\ntext\n\n#### Deep\n\n- item\n\n  > quoted\n\n<div>\nhtml\n</div>\n\n- last\n";
        assert_eq!(
            found(body, 0)
                .into_iter()
                .map(|(line, problem)| format!("{} {}", line.unwrap(), problem.split_whitespace().nth(1).unwrap()))
                .collect::<Vec<_>>(),
            ["3 horizontal", "7 depth-4", "11 quote", "13 block"]
        );
        assert_eq!(check(body, 0)[0].text, "---");
        assert!(check(body, 0).iter().all(|p| !p.instead.is_empty()));
    }

    #[test]
    fn what_apple_notes_can_hold_passes() {
        let body = "Title\n\n## Heading\n\n- [ ] todo\n- [x] done\n  1. one\n\n> quote\n\n```\ncode\n```\n\n\
                    **bold** *it* ~~no~~ <u>under</u> `code` [link](https://example.com) ![x](https://example.com/x.png)\n";
        assert_eq!(check(body, 0), []);
        assert_eq!(check("", 0), []);
    }

    #[test]
    fn the_note_s_own_tables_pass_and_shift_no_line() {
        let table = "| A | B |\n| - | - |\n| 1 | 2 |\n";
        let body = format!("Title\n{table}after\n\n***\n");
        assert_eq!(found(&body, 1).iter().map(|f| f.0).collect::<Vec<_>>(), [Some(7)]);
        assert_eq!(
            found(&body, 0).iter().map(|f| f.0).collect::<Vec<_>>(),
            [Some(2), Some(7)]
        );
        assert_eq!(found("Title\n", 1)[0].0, None);
    }

    #[test]
    fn a_table_in_a_list_or_a_quote_is_found() {
        let in_list = "- item\n\n  | A | B |\n  | - | - |\n  | 1 | 2 |\n";
        assert_eq!(
            found(in_list, 0),
            [(
                Some(3),
                "a table inside a list item has no Apple Notes equivalent".to_owned()
            )]
        );
        let quoted = "> | A | B |\n> | - | - |\n> | 1 | 2 |\n";
        assert_eq!(
            found(quoted, 0),
            [(Some(1), "Apple Notes has no table inside a quote".to_owned())]
        );
    }

    #[test]
    fn a_refusal_names_the_first_few() {
        let problems = check("a\n\n---\n\n---\n\n---\n\n---\n\n---\n", 0);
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
