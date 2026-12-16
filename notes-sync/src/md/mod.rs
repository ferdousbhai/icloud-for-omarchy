//! Markdown rendering/parsing, frontmatter, titles and file names.
//!
//! Originally derived from icloud-md. The contract with the codec is `crate::doc::format`, which
//! also holds noteFormat's round-trip projection (normalizeSpans & co.).
//!
//! | module | what (icloud-md origin) |
//! |---|---|
//! | `render`, `to_markdown` | renderNoteMarkdown + the remark-stringify / mdast-util-to-markdown / mdast-util-gfm subset it runs |
//! | `parse`, `mdast_fix` | parseNoteMarkdown over markdown-rs, plus fixups where markdown-rs's tree differs from micromark's |
//! | `table` | markdownTable |
//! | `check` | (this crate) what in a note Apple Notes can't hold, with the line of each |
//! | `spelling` | (this crate) Markdown spelling versions; a file of spelling 1 rewritten in spelling 2 |
//! | `frontmatter`, `yaml` | frontmatter + noteIdFrontmatter, and the slice of the `yaml` package they use |
//! | `title`, `filename` | noteTitleParagraph, titleFilename, filename |
//!
//! Output is frozen by golden corpora (`tests/golden/`, checked by
//! `tests/md_*_golden.rs`), first recorded from icloud-md's own code and now
//! from this crate.

pub mod check;
pub mod filename;
pub mod frontmatter;
mod mdast_fix;
pub mod parse;
pub mod render;
pub mod spelling;
pub mod table;
pub mod title;
pub mod to_markdown;
pub mod yaml;
