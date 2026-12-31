//! Committing: only what was committed goes to iCloud, as it was then, and
//! the vault's git history says what changed, when, where and why.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use icloud_notes_sync::cmd::check::run_check;
use icloud_notes_sync::cmd::commit::{CommitOptions, CommitResult, run_commit, uncommitted};
use icloud_notes_sync::cmd::push::{self, PushOptions, PushResult};
use icloud_notes_sync::cmd::sync::{run_pull_with, run_push_with};
use icloud_notes_sync::cmd::{Error, NoProgress};
use icloud_notes_sync::vault::base::write_base_copy;
use icloud_notes_sync::vault::commits::Committed;
use icloud_notes_sync::vault::gitlog;

use crate::cmd_push_guards::{NOTE, NOTE_FILE, Server, append, cloned_vault, read, serve, state};

struct Vault {
    _dir: icloud_session::temp::TempDir,
    path: PathBuf,
    server: Arc<Server>,
}

impl Vault {
    fn new(server: &Arc<Server>) -> Vault {
        let dir = icloud_session::temp::tempdir().unwrap();
        Vault {
            path: cloned_vault(dir.path()),
            _dir: dir,
            server: server.clone(),
        }
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.path.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn rename(&self, from: &str, to: &str) {
        std::fs::rename(self.path.join(from), self.path.join(to)).unwrap();
    }

    fn remove(&self, file: &str) {
        std::fs::remove_file(self.path.join(file)).unwrap();
    }

    fn try_commit(&self, message: &str, files: &[&str]) -> Result<CommitResult, Error> {
        run_commit(
            &self.path,
            &CommitOptions {
                message: (!message.is_empty()).then(|| message.to_owned()),
                files: files.iter().map(|f| (*f).to_owned()).collect(),
                ..Default::default()
            },
        )
    }

    fn commit(&self, message: &str, files: &[&str]) -> Vec<String> {
        let done = self.try_commit(message, files).unwrap();
        done.committed.into_iter().map(|c| c.file).collect()
    }

    /// What the Notes app pushes.
    fn push(&self) -> PushResult {
        let options = PushOptions {
            committed: true,
            ..Default::default()
        };
        let pushed = run_push_with(&serve(&self.server), &self.path, &mut |_| {}, &options).unwrap();
        assert_eq!(pushed.failures(), Vec::<&str>::new());
        pushed
    }

    fn pull(&self) {
        run_pull_with(&serve(&self.server), &self.path, &mut NoProgress, &mut |_| {}).unwrap();
    }

    fn waiting(&self) -> usize {
        Committed::read(&self.path).unwrap().changes.len()
    }

    fn uncommitted(&self) -> Vec<String> {
        uncommitted(&self.path).unwrap().into_iter().map(|c| c.file).collect()
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(gitlog::path(&self.path))
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
    }

    /// The history, oldest first: each commit's author and message.
    fn log(&self) -> Vec<String> {
        let log = self.git(&["log", "--reverse", "--format=%an: %s"]);
        log.lines().map(str::to_owned).collect()
    }

    /// The last `n` commits, oldest first.
    fn last(&self, n: usize) -> Vec<String> {
        let log = self.log();
        log[log.len() - n..].to_vec()
    }

    /// The notes of the last commit.
    fn recorded(&self) -> Vec<String> {
        let files = self.git(&["-c", "core.quotePath=false", "ls-tree", "-r", "--name-only", "main"]);
        files.lines().map(str::to_owned).collect()
    }
}

fn with_note() -> (Arc<Server>, Vault) {
    let server = Arc::new(Server::with_note());
    let vault = Vault::new(&server);
    (server, vault)
}

fn body(vault: &Path, file: &str) -> String {
    let text = read(vault, file);
    match text.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---\n")) {
        Some((_, body)) => body.to_owned(),
        None => text,
    }
}

#[test]
fn nothing_goes_to_icloud_before_it_is_committed() {
    let (server, vault) = with_note();
    append(&vault.path, NOTE_FILE, "\nA line added here.\n");
    vault.write("New.md", "A new note\n");

    assert_eq!(vault.push().pushed, Some(0));
    assert_eq!(server.operations(), []);
    assert_eq!(vault.uncommitted(), [NOTE_FILE, "New.md"]);

    assert_eq!(vault.commit("Add a line", &[NOTE_FILE]), [NOTE_FILE]);
    assert_eq!(vault.uncommitted(), ["New.md"]);
    assert_eq!(vault.push().pushed, Some(1));
    assert_eq!(server.operations(), [("update".to_owned(), NOTE.to_owned())]);
    assert_eq!(vault.waiting(), 0);
    assert_eq!(vault.uncommitted(), ["New.md"]);

    // Everything there is, when no note is named.
    assert_eq!(vault.commit("", &[]), ["New.md"]);
    vault.push();
    assert_eq!(server.operations().len(), 2);
    assert_eq!(vault.uncommitted(), Vec::<String>::new());
}

#[test]
fn a_note_edited_after_its_commit_waits_for_another() {
    let (server, vault) = with_note();
    append(&vault.path, NOTE_FILE, "\nFinished.\n");
    vault.commit("Finish", &[]);
    append(&vault.path, NOTE_FILE, "Half a thou");
    assert_eq!(vault.push().pushed, Some(0));
    assert_eq!(server.operations(), []);
    assert_eq!(vault.uncommitted(), [NOTE_FILE]);
    // The commit is in the history, whatever became of it.
    assert!(
        vault
            .git(&["show", &format!("main:{NOTE_FILE}")])
            .ends_with("Finished.")
    );

    vault.commit("Finish the thought", &[]);
    assert_eq!(vault.push().pushed, Some(1));
    assert_eq!(
        vault.last(2),
        ["this computer: Finish", "this computer: Finish the thought"]
    );
}

/// A note takes the folders it needs along, and no other.
#[test]
fn a_new_note_goes_with_its_folder() {
    let (server, vault) = with_note();
    vault.write("Work/Plans/Q3.md", "Ship it\n");
    vault.write("Home/List.md", "Milk\n");
    let done = vault.try_commit("Plan Q3", &["Work/Plans/Q3.md"]).unwrap();
    assert_eq!(done.committed.len(), 1);
    vault.push();
    let created: Vec<String> = server.operations().into_iter().map(|(kind, _)| kind).collect();
    assert_eq!(created, ["create"; 3], "two folders and a note");
    assert_eq!(vault.uncommitted(), ["Home/List.md", "Home"]);
    assert_eq!(vault.recorded(), [NOTE_FILE, "Work/Plans/Q3.md"]);
}

/// A folder named for a commit stands for what is in it, its own rename and
/// deletion included; one note named in a renamed folder takes it all.
#[test]
fn a_folder_is_committed_with_what_is_in_it() {
    let (_, vault) = with_note();
    vault.write("Work/a.md", "A\n");
    vault.write("Work/b.md", "B\n");
    vault.commit("Two notes", &["Work"]);
    vault.push();

    vault.rename("Work", "Office");
    vault.commit("", &["Office/a.md"]);
    assert_eq!(vault.uncommitted(), Vec::<String>::new());
    vault.push();
    assert_eq!(vault.waiting(), 0);
    assert_eq!(vault.recorded(), ["Office/a.md", "Office/b.md", NOTE_FILE]);
    assert_eq!(vault.last(1), ["this computer: Rename folder Work to Office"]);

    std::fs::remove_dir_all(vault.path.join("Office")).unwrap();
    vault.commit("", &["Office/a.md"]);
    vault.push();
    // Not the folder: one of its notes is not committed.
    assert!(state(&vault.path).folders.unwrap().values().any(|f| f.name == "Office"));
    vault.commit("", &["Office"]);
    vault.push();
    assert!(!state(&vault.path).folders.unwrap().values().any(|f| f.name == "Office"));
    assert_eq!(vault.recorded(), [NOTE_FILE]);
    assert_eq!(vault.last(1), ["this computer: Delete folder Office"]);
}

/// What another device changed comes in without asking, and into a commit
/// that has not gone yet: that one still goes.
#[test]
fn a_pull_keeps_a_commit_it_merges_into() {
    let (server, vault) = with_note();
    let other = Vault::new(&server);
    let text = body(&vault.path, NOTE_FILE);
    let first = text.lines().next().unwrap().to_owned();
    for v in [&vault, &other] {
        append(&v.path, NOTE_FILE, "\none\n\ntwo\n\nthree\n");
    }
    other.commit("", &[]);
    other.push();
    std::fs::write(vault.path.join(NOTE_FILE), read(&other.path, NOTE_FILE)).unwrap();
    vault.pull();
    assert_eq!(vault.uncommitted(), Vec::<String>::new());

    let change = |v: &Vault, from: &str, to: &str| {
        let changed = read(&v.path, NOTE_FILE).replace(from, to);
        std::fs::write(v.path.join(NOTE_FILE), changed).unwrap();
    };
    change(&other, "one", "one, from the phone");
    other.commit("", &[]);
    other.push();
    change(&vault, "three", "three, from here");
    vault.commit("Say where", &[]);
    vault.pull();
    let merged = body(&vault.path, NOTE_FILE);
    assert!(
        merged.contains("one, from the phone") && merged.contains("three, from here"),
        "{merged}"
    );
    assert!(merged.starts_with(&first));
    assert_eq!(vault.uncommitted(), Vec::<String>::new(), "still committed");
    assert_eq!(vault.push().pushed, Some(1));
    other.pull();
    assert_eq!(body(&other.path, NOTE_FILE), merged);
    assert_eq!(other.last(1), [format!("iCloud: Edit {NOTE_FILE}")]);
}

/// A pull also leaves what is not committed as it is: not committed.
#[test]
fn a_pull_commits_nothing() {
    let (server, vault) = with_note();
    append(&vault.path, NOTE_FILE, "\nA draft\n");
    vault.pull();
    assert_eq!(vault.uncommitted(), [NOTE_FILE]);
    vault.push();
    assert_eq!(server.operations(), []);
}

/// The history follows iCloud note by note, dated when each was changed.
#[test]
fn what_icloud_changed_is_in_the_history() {
    let (server, vault) = with_note();
    let other = Vault::new(&server);
    vault.pull();
    assert_eq!(vault.last(1), ["iCloud: The notes when this history began"]);
    let began = vault.log().len();

    other.write("Trips/Bird’s été.md", "Bird’s été\nHeron\n");
    other.commit("", &[]);
    other.push();
    vault.pull();
    assert_eq!(vault.last(1), ["iCloud: Add Trips/Bird’s été.md"]);

    other.rename("Trips/Bird’s été.md", "Bird’s été.md");
    other.commit("", &[]);
    other.push();
    vault.pull();
    let log = vault.log();
    assert_eq!(log.len(), began + 2, "one commit a change, and none without: {log:?}");
    assert_eq!(log[began + 1], "iCloud: Move Trips/Bird’s été.md to Bird’s été.md");
    assert_eq!(vault.recorded(), ["Bird’s été.md", NOTE_FILE]);

    other.remove("Bird’s été.md");
    other.commit("", &["Bird’s été.md"]);
    other.push();
    vault.pull();
    assert_eq!(vault.last(1), ["iCloud: Delete Bird’s été.md"]);
    assert_eq!(vault.recorded(), [NOTE_FILE]);
    vault.pull();
    assert_eq!(vault.log().len(), began + 3);
    // A bare repository: nothing in it can change the notes.
    assert_eq!(vault.git(&["rev-parse", "--is-bare-repository"]), "true");
}

/// What was committed here is not said again when it comes back from iCloud.
#[test]
fn a_commit_is_in_the_history_once() {
    const IDEA: &str = "An \"idea\" \\ – été.md";
    let (_, vault) = with_note();
    vault.write(IDEA, "An idea\n");
    vault.commit("Write the idea down", &[]);
    let log = vault.log();
    assert_eq!(log.last().unwrap(), "this computer: Write the idea down");
    vault.pull(); // before it was sent
    vault.push();
    vault.pull();
    assert_eq!(vault.log(), log);
    assert_eq!(vault.git(&["show", &format!("main:{IDEA}")]), "An idea");
}

/// A note renamed, or thrown away, before iCloud got it leaves no trace of
/// its first name.
#[test]
fn a_commit_replaces_an_unsent_one() {
    let (server, vault) = with_note();
    vault.write("Draft.md", "Words\n");
    vault.commit("", &[]);
    vault.rename("Draft.md", "Essay.md");
    vault.commit("Name it", &[]);
    assert_eq!(vault.recorded(), ["Essay.md", NOTE_FILE]);

    vault.remove("Essay.md");
    vault.commit("", &[]);
    assert_eq!(vault.recorded(), [NOTE_FILE]);
    assert_eq!(vault.last(1), ["this computer: Delete Essay.md"]);
    assert_eq!(vault.waiting(), 0);
    vault.push();
    assert_eq!(server.operations(), []);

    // The same for a note iCloud has: the second name is not left behind.
    vault.rename(NOTE_FILE, "Once.md");
    vault.commit("", &[]);
    vault.rename("Once.md", "Twice.md");
    vault.commit("", &[]);
    assert_eq!(vault.recorded(), ["Twice.md"]);
}

/// The versions kept before there was a history are where it starts.
#[test]
fn the_history_starts_with_the_versions_kept_so_far() {
    let (server, vault) = with_note();
    for line in ["one", "two"] {
        append(&vault.path, NOTE_FILE, &format!("\n{line}\n"));
        // The push alone, as it was before there was a history.
        let everything = PushOptions::default();
        push::run_push_with(&serve(&server), &vault.path, &mut |_| {}, &everything).unwrap();
    }
    append(&vault.path, NOTE_FILE, "\nthree\n");
    vault.commit("Add three", &[]);
    let saved = format!("saved version: Saved version of {NOTE_FILE}");
    let log = vault.log();
    assert_eq!(
        log[log.len() - 4..],
        [
            &saved,
            &saved,
            "iCloud: The notes when this history began",
            "this computer: Add three"
        ]
    );
    let lines = |commit: &str| -> Vec<bool> {
        let text = vault.git(&["show", &format!("{commit}:{NOTE_FILE}")]);
        ["one", "two", "three"]
            .map(|line| text.lines().any(|l| l == line))
            .to_vec()
    };
    assert_eq!(lines("main~3"), [false, false, false]);
    assert_eq!(lines("main~2"), [true, false, false]);
    assert_eq!(lines("main~1"), [true, true, false]);
    // A kept version reads back as the note's file had it.
    let added = vault.git(&["diff", "--numstat", "main~2", "main~1"]);
    assert!(added.split('\t').nth(1) == Some("0"), "{added}");
    assert_eq!(lines("main"), [true, true, true]);
}

/// No history is no reason to fail a commit or a sync.
#[test]
fn a_history_that_cannot_be_written_stops_nothing() {
    let (server, vault) = with_note();
    std::fs::write(gitlog::path(&vault.path), "not a repository").unwrap();
    append(&vault.path, NOTE_FILE, "\nMore\n");
    vault.commit("Add more", &[]);
    vault.push();
    vault.pull();
    assert_eq!(server.operations().len(), 1);

    // Once it can be, it starts from the notes as they are.
    std::fs::remove_file(gitlog::path(&vault.path)).unwrap();
    vault.pull();
    assert_eq!(vault.recorded(), [NOTE_FILE]);
}

#[test]
fn a_commit_says_what_it_would_do_and_what_it_cannot() {
    let (_, vault) = with_note();
    vault.write("Empty.md", "");
    append(&vault.path, NOTE_FILE, "\nMore\n");
    let options = CommitOptions {
        dry_run: true,
        ..Default::default()
    };
    let would = run_commit(&vault.path, &options).unwrap();
    assert_eq!(would.message, format!("Edit {NOTE_FILE}"));
    assert_eq!(
        would.refused.iter().map(|e| e.file.as_str()).collect::<Vec<_>>(),
        ["Empty.md"]
    );
    assert_eq!(vault.uncommitted(), [NOTE_FILE]);
    assert!(!gitlog::path(&vault.path).exists());
}

#[test]
fn the_command_lists_what_it_took_and_what_it_left() {
    let (_, vault) = with_note();
    append(&vault.path, NOTE_FILE, "\nA line added here.\n");
    vault.write("New.md", "A new note\n");
    let out = Command::new(env!("CARGO_BIN_EXE_icloud-notes-sync"))
        .args(["--styled", "commit", "--file", "New.md", "-m", "For the trip"])
        .arg(&vault.path)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("Committed:\n  Add New.md\nNot committed:\n  Edit {NOTE_FILE}\nCommitted 1 change: For the trip\n")
    );
}

/// Each problem `check` finds, as "file:line problem" ("-" without a line).
fn problems(v: &Vault, files: &[&str]) -> Vec<String> {
    let files: Vec<String> = files.iter().map(|f| (*f).to_owned()).collect();
    let found = run_check(&v.path, &files).unwrap().problems;
    found
        .into_iter()
        .map(|p| {
            let line = p.problem.line.map_or("-".to_owned(), |line| line.to_string());
            format!("{}:{line} {}", p.file, p.problem.problem)
        })
        .collect()
}

#[test]
fn what_apple_notes_cannot_hold_is_found_before_it_is_committed() {
    let (_, v) = with_note();
    assert_eq!(run_check(&v.path, &[]).unwrap().checked, 0);
    v.write("Work/Plan.md", "Plan\n\n---\n\n- one\n\n  ```\n  code\n  ```\n");
    v.write(
        "Torn.md",
        "Torn\n<<<<<<< local\na\n||||||| base\n=======\nb\n>>>>>>> remote\n",
    );
    append(&v.path, NOTE_FILE, "\n#### Deep\n");
    // Counted in the note's text, without the ID block its file starts with.
    let deep = body(&v.path, NOTE_FILE)
        .trim_start()
        .lines()
        .position(|line| line == "#### Deep")
        .unwrap()
        + 1;
    let rule = "Work/Plan.md:3 a horizontal rule has no Apple Notes equivalent";
    let code = "Work/Plan.md:7 a code block inside a list item has no Apple Notes equivalent";
    let found = problems(&v, &[]);
    assert_eq!(found.len(), 4, "{found:?}");
    assert!(
        found[0].starts_with(&format!("{NOTE_FILE}:{deep} a depth-4 heading")),
        "{found:?}"
    );
    assert!(
        found[1].starts_with("Torn.md:- still contains diff3 conflict markers"),
        "{found:?}"
    );
    assert_eq!(found[2..], [rule, code]);
    assert_eq!(problems(&v, &["Work"]), [rule, code]);

    // Committed all the same, with the reason at once.
    let done = v.try_commit("Plan the week", &["Work"]).unwrap();
    assert_eq!(done.committed.iter().filter(|c| c.file == "Work/Plan.md").count(), 1);
    let refused: Vec<&str> = done.refused.iter().map(|e| e.file.as_str()).collect();
    assert_eq!(refused, ["Work/Plan.md"]);
    let reason = done.refused[0].reason.as_deref().unwrap();
    assert!(
        reason.starts_with("line 3 (\"---\"): a horizontal rule") && reason.contains("; line 7 "),
        "{reason}"
    );
    assert_eq!(v.last(1), ["this computer: Plan the week"]);
    // The push says the same.
    let pushed = v.push();
    let entry = pushed.entries.iter().find(|e| e.entry.file == "Work/Plan.md").unwrap();
    assert_eq!(entry.entry.reason.as_deref(), Some(reason));
}

#[test]
fn tables_and_a_note_only_moved_are_no_problem() {
    let table = "\n| A | B |\n| - | - |\n| 1 | 2 |\n";
    let (_, v) = with_note();
    let before = body(&v.path, NOTE_FILE).trim_start().to_owned();
    append(&v.path, NOTE_FILE, table);
    assert_eq!(problems(&v, &[]), Vec::<String>::new());
    append(&v.path, NOTE_FILE, "\n| C | D |\n| - | - |\n| 1 |\n");
    let found = problems(&v, &[]);
    assert!(
        found.len() == 1 && found[0].ends_with("as many cells as its first row"),
        "{found:?}"
    );
    // One the note has in iCloud can't be taken out.
    let (_, v) = with_note();
    write_base_copy(&v.path, NOTE, &format!("{before}{table}")).unwrap();
    append(&v.path, NOTE_FILE, "\nMore\n");
    let found = problems(&v, &[]);
    assert!(
        found.len() == 1 && found[0].starts_with("Test Note.md:- a table was taken out"),
        "{found:?}"
    );

    // What iCloud has is as Apple Notes wrote it, wherever it is moved to.
    let (_, v) = with_note();
    write_base_copy(&v.path, NOTE, "Title\n\n---\n").unwrap();
    let text = read(&v.path, NOTE_FILE).replace(&body(&v.path, NOTE_FILE), "Title\n\n---\n");
    v.write(NOTE_FILE, &text);
    v.rename(NOTE_FILE, "Moved.md");
    assert_eq!(problems(&v, &[]), Vec::<String>::new());
}

/// Most of the vault gone at once is asked about when it is committed.
#[test]
fn deleting_most_of_the_notes_is_not_committed_unasked() {
    let (server, vault) = with_note();
    for n in 0..12 {
        vault.write(&format!("Note {n}.md"), &format!("Number {n}\n"));
    }
    vault.commit("", &[]);
    vault.push();
    for n in 0..12 {
        vault.remove(&format!("Note {n}.md"));
    }
    assert!(matches!(vault.try_commit("", &[]), Err(Error::TooManyDeletions { .. })));
    assert_eq!(vault.waiting(), 0);
    let before = server.operations().len();
    let options = CommitOptions {
        allow_deletes: true,
        ..Default::default()
    };
    run_commit(&vault.path, &options).unwrap();
    vault.push();
    assert_eq!(server.operations().len(), before + 12);
}

/// A record that cannot be read is not an empty one: nothing is sent or
/// overwritten by its loss.
#[test]
fn a_damaged_record_of_commits_is_an_error_and_is_kept() {
    let (server, vault) = with_note();
    append(&vault.path, NOTE_FILE, "\nMore\n");
    vault.commit("Add more", &[]);
    let record = vault.path.join(".icloud-notes/committed.json");
    let whole = std::fs::read(&record).unwrap();
    std::fs::write(&record, &whole[..whole.len() / 2]).unwrap();
    let damaged = std::fs::read(&record).unwrap();

    assert!(matches!(
        vault.try_commit("Again", &[]),
        Err(Error::CorruptStateFile(_))
    ));
    let options = PushOptions {
        committed: true,
        ..Default::default()
    };
    let pushed = run_push_with(&serve(&server), &vault.path, &mut |_| {}, &options);
    assert!(matches!(pushed, Err(Error::CorruptStateFile(_))));
    assert_eq!(std::fs::read(&record).unwrap(), damaged);

    std::fs::write(&record, whole).unwrap();
    vault.push();
    assert_eq!(server.operations().len(), 1);
}

/// In a vault that is a Git repository of its own, a commit Git refuses is
/// said, and one it can make leaves out what it does not know.
#[test]
fn a_git_vault_says_when_git_refuses() {
    let (_, vault) = with_note();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&vault.path)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    git(&["init", "--quiet"]);
    let state = state(&vault.path);
    let gone = ["Never there.md".to_owned()];
    let record = || {
        let changes = push::local_changes(&vault.path).unwrap().changes;
        gitlog::record(&vault.path, &state, &changes, &gone, "Add more", 0)
    };
    append(&vault.path, NOTE_FILE, "\nMore\n");
    std::fs::write(vault.path.join(".git/index.lock"), "").unwrap();
    let refused = record().unwrap_err().to_string();
    assert!(refused.contains("index.lock"), "{refused}");

    std::fs::remove_file(vault.path.join(".git/index.lock")).unwrap();
    record().unwrap();
    assert_eq!(git(&["log", "--format=%s"]), "Add more\n");
}
