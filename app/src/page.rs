//! Paging, the same on every `list` and `search` of `icloud` (docs/CLI.md, "The grammar"): `--limit N` items a
//! page, `--page-token T` for the page after the one whose `meta.next_page_token` was T, and `--all` to follow
//! the pages up to [`ALL_CAP`] items.
//!
//! A command that has every item at hand (a cache, a folder, a catalog, one answer of iCloud's) pages it with
//! [`Paging::page`]: the token is the offset of the next page. One whose service pages by itself (iCloud Mail's
//! threads, by time) keeps its own token and only uses [`Paging::token`] to read it back.

use icloud_session::output::{CliError, Response};

/// `--all` follows the pages up to this many items; past it, `meta.next_page_token` says where the rest begin.
pub const ALL_CAP: usize = 1000;

/// `--page-token` and `--all`: flattened into each `list` and `search` beside its own `--limit`.
#[derive(clap::Args, Debug, Clone, Default)]
pub struct Paging {
    /// The page after the one whose meta.next_page_token this is (with the same command and options)
    #[arg(long, value_name = "TOKEN")]
    pub page_token: Option<String>,
    /// Follow the pages, up to 1000 items (meta.next_page_token says where any rest begin)
    #[arg(long)]
    pub all: bool,
}

/// One page of a list, and the token of the next when there is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next: Option<String>,
    /// How many items the whole list had.
    pub total: usize,
}

impl<T> Page<T> {
    /// `response` with `meta.next_page_token` when there is a next page.
    pub fn meta(&self, response: Response) -> Response {
        next_meta(response, self.next.as_deref())
    }
}

/// `response` with `meta.next_page_token` set to `next`, when there is one.
pub fn next_meta(response: Response, next: Option<&str>) -> Response {
    match next {
        Some(next) => response.meta("next_page_token", next),
        None => response,
    }
}

fn bad_token(token: &str) -> CliError {
    crate::cli::usage(format!("--page-token {token} is not a page token of this command"))
        .hint("pass the meta.next_page_token the same command printed, unchanged")
}

impl Paging {
    /// How many items a page holds: `limit`, or [`ALL_CAP`] with `--all`.
    pub fn size(&self, limit: usize) -> usize {
        if self.all { ALL_CAP } else { limit.max(1) }
    }

    /// Where the page starts: 0, or the offset `--page-token` carries.
    pub fn offset(&self) -> Result<usize, CliError> {
        match &self.page_token {
            None => Ok(0),
            Some(token) => token
                .strip_prefix('o')
                .and_then(|n| n.parse().ok())
                .ok_or_else(|| bad_token(token)),
        }
    }

    /// The value of a token a command made itself with `prefix` (`b` for iCloud Mail's "before"), if one was given.
    pub fn token(&self, prefix: char) -> Result<Option<String>, CliError> {
        match &self.page_token {
            None => Ok(None),
            Some(token) => token
                .strip_prefix(prefix)
                .filter(|rest| !rest.is_empty())
                .map(|rest| Some(rest.to_string()))
                .ok_or_else(|| bad_token(token)),
        }
    }

    /// The page of `items` (the whole list, in order) this asks for, `limit` a page.
    pub fn page<T>(&self, items: Vec<T>, limit: usize) -> Result<Page<T>, CliError> {
        let total = items.len();
        self.page_of_first(items, total, limit)
    }

    /// [`Paging::page`] of a list of `total` items given only the first of them, in order: at least
    /// [`Paging::want`] (or all there are). For a source too large to hold whole.
    pub fn page_of_first<T>(&self, first: Vec<T>, total: usize, limit: usize) -> Result<Page<T>, CliError> {
        let start = self.offset()?;
        let size = self.size(limit);
        let end = start.saturating_add(size).min(total);
        let next = (end < total).then(|| offset_token(end));
        let items = first.into_iter().skip(start).take(size).collect();
        Ok(Page { items, next, total })
    }

    /// How many items to ask a source for so that this page can be cut from the start of what it gives: the
    /// offset, the page, and one more to tell whether there is a next page.
    pub fn want(&self, limit: usize) -> Result<usize, CliError> {
        Ok(self.offset()?.saturating_add(self.size(limit)).saturating_add(1))
    }
}

/// A token for the page that starts at `offset`, as [`Paging::offset`] reads it.
pub fn offset_token(offset: usize) -> String {
    format!("o{offset}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paging(token: Option<&str>, all: bool) -> Paging {
        Paging {
            page_token: token.map(str::to_string),
            all,
        }
    }

    #[test]
    fn pages_follow_one_another_to_the_end() {
        let items: Vec<u32> = (0..7).collect();
        let first = paging(None, false).page(items.clone(), 3).unwrap();
        assert_eq!(
            (first.items.clone(), first.next.as_deref()),
            (vec![0, 1, 2], Some("o3"))
        );
        let second = paging(first.next.as_deref(), false).page(items.clone(), 3).unwrap();
        assert_eq!(
            (second.items.clone(), second.next.as_deref()),
            (vec![3, 4, 5], Some("o6"))
        );
        let last = paging(second.next.as_deref(), false).page(items.clone(), 3).unwrap();
        assert_eq!((last.items, last.next), (vec![6], None));
        assert_eq!(last.total, 7);
    }

    #[test]
    fn all_takes_up_to_the_cap() {
        let items: Vec<usize> = (0..ALL_CAP + 5).collect();
        let page = paging(None, true).page(items, 10).unwrap();
        assert_eq!(page.items.len(), ALL_CAP);
        assert_eq!(page.next, Some(offset_token(ALL_CAP)));
    }

    #[test]
    fn a_token_not_made_here_is_a_usage_error() {
        for bad in ["", "x3", "o", "o-1", "b123"] {
            let e = paging(Some(bad), false).offset().unwrap_err();
            assert_eq!(e.code, "usage", "{bad}");
        }
        assert_eq!(paging(Some("b17"), false).token('b').unwrap().as_deref(), Some("17"));
        assert_eq!(paging(Some("o17"), false).token('b').unwrap_err().code, "usage");
        assert_eq!(paging(None, false).token('b').unwrap(), None);
    }

    #[test]
    fn a_page_past_the_end_is_empty() {
        let page = paging(Some("o50"), false).page(vec![1, 2], 10).unwrap();
        assert!(page.items.is_empty());
        assert_eq!(page.next, None);
    }
}
