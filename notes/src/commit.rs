//! What goes to iCloud: nothing on its own. The engine sends what was
//! committed (`icloud-notes-sync commit`). What the window changes itself is
//! committed by its next sync, or by the timer's once the window is closed;
//! a command's change by the command (`--push`, `commit`); and a change made
//! by anything else (an agent, an editor) waits until someone commits it.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use icloud_app::store;
use serde_json::{Map, Value};

use crate::backend::{Backend, Role};

/// A note left alone this long is done, even when it is still open.
const LEFT_ALONE: Duration = Duration::from_secs(5 * 60);
/// Every change in the vault, as the engine names it.
const EVERYTHING: &str = ".";
/// What the window changed and has not committed yet, beside the vault's
/// state: the timer's sync commits it when the window ended before it could.
const EDITED_FILE: &str = "edited-in-notes.json";

/// What the next sync commits before it sends anything.
#[derive(Debug, Clone, Default)]
pub(crate) struct Commit {
    /// The notes and folders changed, vault-relative, and when last.
    files: BTreeMap<String, Instant>,
    message: String,
    /// Commit the deletion of most of the notes too (`--yes`).
    allow_deletions: bool,
}

impl Commit {
    /// The words for it that the engine's `sync` and `background` take.
    pub(crate) fn args(&self) -> Vec<String> {
        let mut args: Vec<String> = Vec::new();
        for file in self.files.keys() {
            args.extend(["--commit".into(), file.clone()]);
        }
        if !args.is_empty() && !self.message.is_empty() {
            args.extend(["--message".into(), self.message.clone()]);
        }
        args
    }

    pub(crate) fn allows_deletions(&self) -> bool {
        self.allow_deletions
    }
}

/// A change here that is not committed, as the engine lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uncommitted {
    /// "create", "update", "move", "delete", "createFolder", "renameFolder" or "deleteFolder".
    pub kind: String,
    pub file: String,
    /// Where it was, for a move.
    pub previous_file: String,
}

impl Uncommitted {
    pub fn list(changes: Option<&Value>) -> Vec<Uncommitted> {
        let text = |change: &Map<String, Value>, key: &str| {
            change.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
        };
        changes
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .map(|change| Uncommitted {
                kind: text(change, "kind"),
                file: text(change, "file"),
                previous_file: text(change, "previousFile"),
            })
            .collect()
    }
}

/// Whether `file` is `path`, or somewhere in it.
fn is_in(file: &str, path: &str) -> bool {
    file.strip_prefix(path)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

impl Backend {
    fn edited_file(&self) -> PathBuf {
        self.vault.state_dir().join(EDITED_FILE)
    }

    /// The vault is this process's now: takes up what a window that ended did
    /// not commit any more.
    pub(crate) fn read_edited(&mut self) {
        if self.role == Role::Cli {
            return;
        }
        let files: Vec<String> = store::read_json(&self.edited_file()).ok().flatten().unwrap_or_default();
        for file in files {
            self.next_commit.files.entry(file).or_insert_with(Instant::now);
        }
        self.keep_edited();
    }

    /// Keeps what this process changed and the engine has not committed yet,
    /// for the next one. The vault's lock guards the file.
    fn keep_edited(&self) {
        if self.role == Role::Cli || !self.vault.cloned() || !self.holds_lock() {
            return;
        }
        let files = self.files_to_commit().collect::<Vec<_>>();
        let kept = if files.is_empty() {
            fs::remove_file(self.edited_file())
        } else {
            store::write_json(&self.edited_file(), &files)
        };
        drop(kept); // the window commits them itself while it is open
    }

    /// What the next sync commits, and the one under way does.
    fn files_to_commit(&self) -> impl Iterator<Item = &String> {
        self.next_commit.files.keys().chain(self.sync.commit.files.keys())
    }

    /// `path` (a note or a folder) was changed here: the next sync commits it.
    pub(crate) fn touch(&mut self, path: &str) {
        if self
            .next_commit
            .files
            .insert(path.to_string(), Instant::now())
            .is_none()
        {
            self.keep_edited();
        }
    }

    /// The notes and folders a command changed, which it commits itself.
    pub(crate) fn take_edits(&mut self) -> Vec<String> {
        std::mem::take(&mut self.next_commit.files).into_keys().collect()
    }

    /// Whether something changed here still has to be committed.
    pub fn has_edits_to_commit(&self) -> bool {
        !self.next_commit.files.is_empty()
    }

    /// The next sync commits every change in the vault, whoever made it.
    pub fn commit_everything(&mut self, message: &str) {
        self.touch(EVERYTHING);
        self.next_commit.message = message.to_string();
    }

    /// The next sync commits the deletion of most of the notes as well.
    pub fn allow_deletions(&mut self) {
        self.next_commit.allow_deletions = true;
    }

    /// Whether the open note is being worked on: a sync that starts on its
    /// own then leaves it out of its commit, until it was left alone a while.
    pub fn set_writing(&mut self, writing: bool) {
        self.writing = writing;
    }

    /// What was not committed when a sync last looked, less what this process
    /// is about to commit itself.
    pub fn uncommitted(&self) -> Vec<&Uncommitted> {
        let pending = |file: &str| {
            self.files_to_commit()
                .any(|path| path == EVERYTHING || is_in(file, path))
        };
        self.uncommitted
            .iter()
            .filter(|change| !pending(&change.file) && !pending(&change.previous_file))
            .collect()
    }

    /// What a run that starts now commits: everything changed here, or all
    /// but the note being written when the run was not `asked` for.
    pub(crate) fn take_commit(&mut self, asked: bool) -> Commit {
        let mut commit = std::mem::take(&mut self.next_commit);
        if self.writing && !asked {
            let open = self.open_file();
            let (keep, take) = std::mem::take(&mut commit.files)
                .into_iter()
                .partition(|(path, at)| is_in(&open, path) && at.elapsed() < LEFT_ALONE);
            commit.files = take;
            self.next_commit.files = keep;
        }
        commit
    }

    /// The run that had the commit to make is over: what it did not make, the
    /// next one tries again. Deleting most of the notes has to be allowed
    /// again then; only a window can ask that, so the timer leaves it there.
    pub(crate) fn commit_ended(&mut self, made: bool, refused: &str) {
        let commit = std::mem::take(&mut self.sync.commit);
        if !made && !(refused == "too_many_deletions" && self.role == Role::Background) {
            for (path, at) in commit.files {
                self.next_commit.files.entry(path).or_insert(at);
            }
            if self.next_commit.message.is_empty() {
                self.next_commit.message = commit.message;
            }
        }
        self.keep_edited();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_changes_are_read_from_the_engines_answer() {
        let answer = serde_json::json!([
            {"kind": "update", "file": "A.md"},
            {"kind": "move", "file": "Work/B.md", "previousFile": "B.md"},
        ]);
        let changes = Uncommitted::list(Some(&answer));
        assert_eq!(changes[0].file, "A.md");
        assert_eq!(changes[1].previous_file, "B.md");
        assert_eq!(Uncommitted::list(None), []);
    }

    #[test]
    fn a_path_is_in_itself_and_its_folders() {
        assert!(is_in("Work/A.md", "Work") && is_in("Work", "Work"));
        assert!(!is_in("Workshop/A.md", "Work") && !is_in("", "Work"));
    }
}
