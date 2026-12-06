//! What a command showed, said to an agent's harness that asked (`icloud_app::sources`): a thread or a draft as
//! the item Ghost draws a card of. From cloud-mail v0.9.0 `crates/cloudmail/src/sources.rs`.

pub use icloud_app::sources::How;
use icloud_app::sources::{self, Item};

use crate::types::{Draft, ThreadSummary};

/// The command's name: what its lines say, and whose `open <id>` takes the id.
pub const NAME: &str = "icloud-mail";

/// A thread's line: its id, its subject, who it is from, when its last message came (Unix ms) and its first words.
fn item(t: &ThreadSummary) -> Item {
    Item {
        id: t.id.clone(),
        // A line needs a title: mail with no subject is said as the commands show it.
        title: if t.subject.trim().is_empty() {
            "(no subject)".into()
        } else {
            t.subject.clone()
        },
        from: t.sender().unwrap_or_default(),
        at: Some(t.last_at).filter(|at| *at > 0),
        text: t.snippet.clone(),
    }
}

/// A draft's line: as a thread's, from "Draft to <whom>".
fn draft_item(d: &Draft) -> Item {
    let to = d.to_line();
    Item {
        from: if to.is_empty() {
            "Draft".into()
        } else {
            format!("Draft to {to}")
        },
        ..item(&d.summary())
    }
}

/// Say the threads a command showed, where a harness asked.
pub fn say<'a>(how: How, threads: impl IntoIterator<Item = &'a ThreadSummary>) {
    sources::say(NAME, how, threads.into_iter().map(item));
}

/// Say the drafts a command showed.
pub fn say_drafts(how: How, drafts: &[Draft]) {
    sources::say(NAME, how, drafts.iter().map(draft_item));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Address;

    #[test]
    fn a_thread_and_a_draft_are_the_items_a_card_is_drawn_of() {
        let thread = ThreadSummary {
            id: "t1".into(),
            subject: "Ferry tickets".into(),
            snippet: "Two for the 9:10.".into(),
            from: Some(Address {
                name: Some("Sara".into()),
                email: "sara@example.com".into(),
            }),
            last_at: 1_760_000_000_000,
            ..Default::default()
        };
        assert_eq!(
            item(&thread),
            Item {
                id: "t1".into(),
                title: "Ferry tickets".into(),
                from: "Sara".into(),
                at: Some(1_760_000_000_000),
                text: "Two for the 9:10.".into(),
            }
        );
        let unnamed = item(&ThreadSummary {
            id: "t2".into(),
            ..Default::default()
        });
        assert_eq!(
            (unnamed.title.as_str(), unnamed.from.as_str(), unnamed.at),
            ("(no subject)", "", None)
        );
        let draft = Draft {
            id: "draft:77".into(),
            to: vec![Address {
                name: None,
                email: "bob@example.com".into(),
            }],
            subject: "Menu".into(),
            text: "First go.\n\nOn Monday, Bob wrote:\n> where?".into(),
            updated_at: 5,
            ..Default::default()
        };
        let said = draft_item(&draft);
        assert_eq!(
            (said.id.as_str(), said.from.as_str(), said.text.as_str(), said.at),
            ("draft:77", "Draft to bob@example.com", "First go.", Some(5))
        );
        assert_eq!(draft_item(&Draft::default()).from, "Draft");
    }
}
