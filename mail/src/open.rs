//! What `icloud mail open <ID>` is asked to show, told by the ID's shape alone: a thread or a draft, by the ID every
//! command prints for it (and says to a harness, `GHOST_SOURCES`). From cloud-mail v0.9.0
//! `crates/cloudmail-api/src/open.rs`.
//!
//! The Mail window (`icloud-mail-app`, the icloud-mail package) shows either, and checks what it is handed with
//! [`Target::parse`] again; without the window, either opens iCloud Mail on the web ([`URL`]) in the desktop's browser.

/// iCloud Mail on the web.
pub const URL: &str = "https://www.icloud.com/mail/";

/// What the argument of `icloud mail open` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A thread, by its ID: `t…`.
    Thread(String),
    /// A draft, by its ID: `draft:…`.
    Draft(String),
}

impl Target {
    /// Reads an argument, or `None` for one that is neither: a message (`t…/m…`) and an attachment (`a…`) are
    /// not what is opened.
    pub fn parse(arg: &str) -> Option<Target> {
        if !printable(arg) {
            return None;
        }
        match arg.strip_prefix("draft:") {
            Some(draft) => word(draft).then(|| Target::Draft(arg.to_string())),
            // `t` and base64url.
            None => arg
                .strip_prefix('t')
                .is_some_and(word)
                .then(|| Target::Thread(arg.to_string())),
        }
    }
}

/// Letters, digits, `-` and `_`: a draft's uid, and base64url.
fn word(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// No spaces and nothing unprintable: an ID is one word.
fn printable(id: &str) -> bool {
    id.chars().all(|c| c.is_ascii_graphic() && c != '%')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_argument_is_told_by_its_shape() {
        assert_eq!(
            Target::parse("teyJtIjoiSU5CT1gifQ-_"),
            Some(Target::Thread("teyJtIjoiSU5CT1gifQ-_".into()))
        );
        assert_eq!(Target::parse("draft:77"), Some(Target::Draft("draft:77".into())));
    }

    #[test]
    fn what_is_not_a_thread_or_a_draft_is_refused() {
        for other in [
            "",
            "t",
            "inbox",
            "draft",
            "draft:",
            "draft:77:1",
            "draft:7 7",
            "draft:$(id)",
            "t a",
            "teyJ%2F",
            // A message's and an attachment's.
            "teyJmIjoiSU5CT1gifQ/meyJmIjoiSU5CT1gifQ",
            "aeyJmIjoiSU5CT1gifQ",
            "meyJmIjoiSU5CT1gifQ",
            // cloud-mail's, with the account's name before it.
            "icloud:teyJtIjoiSU5CT1gifQ",
            "icloud:draft:77",
            "https://example.com/",
            "mailto:sam@example.com",
            "file:///etc/passwd",
            "/etc/passwd",
            "-t",
        ] {
            assert_eq!(Target::parse(other), None, "{other:?}");
        }
    }
}
