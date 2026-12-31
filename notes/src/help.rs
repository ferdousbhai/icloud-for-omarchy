//! The words [`crate::cli`] runs: every command's synopsis, the options it takes and how many arguments. What a
//! person reads of them is `icloud notes --help`, from `command.rs`, which turns its grammar into these words.

/// One command. `options`: what it takes besides the output flags,
/// `--vault`, `--wait` and `--help`.
pub struct Spec {
    pub name: &'static str,
    pub synopsis: &'static str,
    pub options: &'static [&'static str],
    pub min_args: usize,
    pub max_args: usize,
}

// NOTE is a note's vault-relative path ("Groceries.md", "Trips/Kyoto.md", .md optional),
// its apple-note-id, or its title (ignoring case) when exactly one note has it.
pub const SPECS: [Spec; 12] = [
    Spec {
        name: "status",
        synopsis: "status",
        options: &[],
        min_args: 0,
        max_args: 0,
    },
    Spec {
        name: "attach",
        synopsis: "attach NOTE FILE [--push]",
        options: &["--push"],
        min_args: 2,
        max_args: 2,
    },
    Spec {
        name: "detach",
        synopsis: "detach NOTE FILE [--yes] [--push]",
        options: &["--yes", "--push"],
        min_args: 2,
        max_args: 2,
    },
    Spec {
        name: "resolve",
        synopsis: "resolve NOTE (--all local|remote|both | --choices C1,C2,...) [--push]",
        options: &["--all", "--choices", "--push"],
        min_args: 1,
        max_args: 1,
    },
    Spec {
        name: "recover",
        synopsis: "recover NOTE (--strip | --synced) [--push]",
        options: &["--strip", "--synced", "--push"],
        min_args: 1,
        max_args: 1,
    },
    Spec {
        name: "export-pdf",
        synopsis: "export-pdf NOTE",
        options: &[],
        min_args: 1,
        max_args: 1,
    },
    Spec {
        name: "check",
        synopsis: "check [NOTE...]",
        options: &[],
        min_args: 0,
        max_args: usize::MAX,
    },
    Spec {
        name: "sync",
        synopsis: "sync",
        options: &[],
        min_args: 0,
        max_args: 0,
    },
    Spec {
        name: "pull",
        synopsis: "pull",
        options: &[],
        min_args: 0,
        max_args: 0,
    },
    Spec {
        name: "push",
        synopsis: "push [--dry-run]",
        options: &["--dry-run"],
        min_args: 0,
        max_args: 0,
    },
    Spec {
        name: "clone",
        synopsis: "clone",
        options: &[],
        min_args: 0,
        max_args: 0,
    },
    Spec {
        name: "leave",
        synopsis: "leave [--yes]",
        options: &["--yes"],
        min_args: 0,
        max_args: 0,
    },
];

pub fn find(name: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|spec| spec.name == name)
}
