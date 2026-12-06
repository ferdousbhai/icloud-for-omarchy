//! What a command showed, said to an agent's harness that asked: where
//! `GHOST_SOURCES` names a file, each item a command lists or shows in full
//! is a line added to it, one JSON object an item. Ghost draws them as cards
//! under its answer (its CONTRACTS.md, "Sources"). Nothing is written where
//! the variable is not set, and a file that cannot be written changes
//! nothing the command does or prints.
//!
//! Only a command that shows items on its output says them: one that
//! creates, changes, deletes, uploads, syncs, signs in or prints a status
//! says nothing.
//!
//! Every line names the one command, `"app":"icloud"`, and the item as
//! `"id":"<app>:<id>"` (`notes:Notes/Groceries.md`): the argument
//! `icloud open` takes, so that a card runs `icloud open <id>` (the client
//! runs `<app> open <id>` with the line's `app` and `id`).
use std::io::Write;
use std::path::Path;

use serde_json::json;

/// Ghost reads the first 400 lines of the file and draws six cards: a longer
/// list says its first items only.
pub const MOST: usize = 100;

/// The characters of `text` a line carries, and of a title.
const TEXT: usize = 300;

/// Shown in full, or among a list's or a search's items.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    Read,
    Listed,
}

/// One item a command showed. `id` is what the app's own commands take for
/// it; `from` is where it is (a folder, a list, an album), `at` when it is
/// of (Unix milliseconds) and `text` its first words. An empty `from` or
/// `text` and an absent `at` are left out of the line; an item with no id or
/// no title has no line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub from: String,
    pub at: Option<i64>,
    pub text: String,
}

/// The first `most` characters of `text`, its runs of white space one space each.
fn clip(text: &str, most: usize) -> String {
    let mut out = String::new();
    for (n, word) in text.split_whitespace().enumerate() {
        if n > 0 {
            out.push(' ');
        }
        out.push_str(word);
        if out.chars().count() >= most {
            break;
        }
    }
    match out.char_indices().nth(most) {
        Some((end, _)) => out[..end].trim_end().to_string(),
        None => out,
    }
}

/// The app's name in `icloud <app>`: `notes` for `notes` or `icloud-notes`.
fn short(app: &str) -> &str {
    app.strip_prefix("icloud-").unwrap_or(app)
}

fn lines(app: &str, how: How, items: impl IntoIterator<Item = Item>) -> String {
    let app = short(app);
    let how = match how {
        How::Read => "read",
        How::Listed => "listed",
    };
    let mut out = String::new();
    let said = items
        .into_iter()
        .map(|item| (clip(&item.title, TEXT), item))
        .filter(|(title, item)| !item.id.is_empty() && !title.is_empty())
        .take(MOST);
    for (title, item) in said {
        let id = format!("{app}:{}", item.id);
        let mut line = json!({ "app": "icloud", "id": id, "how": how, "title": title });
        let from = item.from.trim();
        if !from.is_empty() {
            line["from"] = json!(from);
        }
        if let Some(at) = item.at {
            line["at"] = json!(at);
        }
        let text = clip(&item.text, TEXT);
        if !text.is_empty() {
            line["text"] = json!(text);
        }
        out.push_str(&line.to_string());
        out.push('\n');
    }
    out
}

/// [`say`], to this file.
pub fn say_to(file: &Path, app: &str, how: How, items: impl IntoIterator<Item = Item>) {
    let lines = lines(app, how, items);
    if lines.is_empty() {
        return;
    }
    // Added to, never rewritten: other commands of the same turn say theirs in the same file.
    if let Ok(mut file) = std::fs::OpenOptions::new().append(true).create(true).open(file) {
        let _ = file.write_all(lines.as_bytes());
    }
}

/// Say the items the app `app` (`notes`, or as it was named, `icloud-notes`) showed, where a harness asked.
pub fn say(app: &str, how: How, items: impl IntoIterator<Item = Item>) {
    if let Some(file) = std::env::var_os("GHOST_SOURCES").filter(|file| !file.is_empty()) {
        say_to(Path::new(&file), app, how, items);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn said(file: &Path) -> Vec<Value> {
        std::fs::read_to_string(file)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn item(id: &str, title: &str) -> Item {
        Item {
            id: id.into(),
            title: title.into(),
            ..Item::default()
        }
    }

    #[test]
    fn each_item_a_command_showed_is_a_line_added_to_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sources.jsonl");
        let groceries = Item {
            from: "Notes".into(),
            at: Some(1_760_000_000_000),
            text: "bread\n\n  milk".into(),
            ..item("Notes/Groceries.md", "Groceries")
        };
        say_to(
            &file,
            "icloud-notes",
            How::Listed,
            [groceries.clone(), item("Plan.md", "Plan")],
        );
        say_to(&file, "notes", How::Read, [groceries]);
        // Nothing shown, an item with no title and one with no id: no line.
        say_to(&file, "icloud-notes", How::Listed, []);
        say_to(&file, "icloud-notes", How::Listed, [item("x", " "), item("", "No id")]);
        let said = said(&file);
        assert_eq!(said.len(), 3);
        assert_eq!(
            said[0],
            json!({ "app": "icloud", "id": "notes:Notes/Groceries.md", "how": "listed", "title": "Groceries",
                "from": "Notes", "at": 1_760_000_000_000i64, "text": "bread milk" })
        );
        // What the item has not is not said.
        assert_eq!(
            said[1],
            json!({ "app": "icloud", "id": "notes:Plan.md", "how": "listed", "title": "Plan" })
        );
        assert_eq!(
            (said[2]["how"].as_str(), said[2]["id"].as_str()),
            (Some("read"), Some("notes:Notes/Groceries.md"))
        );
    }

    #[test]
    fn a_long_list_says_its_first_items_and_a_long_text_its_first_words() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sources.jsonl");
        let long = Item {
            text: "é".repeat(TEXT + 50),
            ..item("0", "Long")
        };
        let many = (1..MOST + 20).map(|n| item(&n.to_string(), "One of many"));
        say_to(&file, "icloud-photos", How::Listed, std::iter::once(long).chain(many));
        let said = said(&file);
        assert_eq!(said.len(), MOST);
        assert_eq!(said[0]["text"].as_str().unwrap().chars().count(), TEXT);
        assert_eq!(said[MOST - 1]["id"], format!("photos:{}", MOST - 1));
    }

    #[test]
    fn a_file_that_cannot_be_written_is_passed_over() {
        let dir = tempfile::tempdir().unwrap();
        // A directory where the file would be, and a folder that is not there.
        say_to(dir.path(), "icloud-notes", How::Read, [item("a", "A")]);
        say_to(
            &dir.path().join("none/sources.jsonl"),
            "icloud-notes",
            How::Read,
            [item("a", "A")],
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
