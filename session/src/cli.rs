//! What every iCloud command line shares (docs/CLI.md): the exit codes and
//! the yes/no prompt. Parsing and reporting are [`crate::output`]'s.
//!
//! Omarchy's command lines exit 0 on success and 1 on any failure, so a
//! script needs nothing but the exit status to know whether a call worked.
//! What kind of failure it was is the stable `code` of the JSON error, which
//! goes to stderr; the numbered exit codes the tools once had (2 usage, 3
//! signed out, 4 not found, 5 unavailable) are gone.

use std::io::{BufRead, IsTerminal, Write};

pub const EXIT_OK: u8 = 0;
/// Every failure, whatever its kind: the JSON `code` tells them apart.
pub const EXIT_ERROR: u8 = 1;

/// The exit code for a process that ends with `exit`: 0 stays 0, and every
/// other number, from a caller that still passes the old ones, becomes 1.
pub fn exit_status(exit: u8) -> u8 {
    if exit == EXIT_OK { EXIT_OK } else { EXIT_ERROR }
}

/// Asks `question [y/N]` on stderr and reads the answer from stdin: true
/// for `y` or `yes` in any case. False, without asking, when stdin is not
/// a terminal (a caller refuses there unless given `--yes`).
pub fn confirm(question: &str) -> bool {
    let stdin = std::io::stdin();
    stdin.is_terminal() && ask(question, stdin.lock(), std::io::stderr())
}

fn ask(question: &str, mut input: impl BufRead, mut output: impl Write) -> bool {
    let _ = write!(output, "{question} [y/N] ");
    let _ = output.flush();
    let mut answer = String::new();
    if input.read_line(&mut answer).is_err() {
        return false;
    }
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

#[cfg(test)]
mod tests {
    use super::{EXIT_ERROR, EXIT_OK, ask, exit_status};

    #[test]
    fn a_process_exits_0_or_1_and_nothing_else() {
        assert_eq!(exit_status(EXIT_OK), 0);
        for old in 1..=u8::MAX {
            assert_eq!(exit_status(old), EXIT_ERROR, "{old}");
        }
    }

    #[test]
    fn only_y_or_yes_confirms() {
        for yes in ["y\n", "Y\n", "yes\n", "YES\n", "Yes\n", "  yEs  \n", "y"] {
            assert!(ask("Go?", yes.as_bytes(), Vec::new()), "{yes:?}");
        }
        for no in ["\n", "", "n\n", "no\n", "yeah\n", "y es\n", "ok\n"] {
            assert!(!ask("Go?", no.as_bytes(), Vec::new()), "{no:?}");
        }
    }

    #[test]
    fn asks_the_question() {
        let mut out = Vec::new();
        ask("Delete 2 items?", "n\n".as_bytes(), &mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "Delete 2 items? [y/N] ");
    }
}
