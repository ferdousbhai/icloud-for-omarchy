//! What only a window reaches of the backend: a save under a running sync
//! (or one waiting for another process's lock), unsaved edits meeting a note
//! that changed on disk or went away, and the warning before a save. (The command line's own use of the backend is
//! held by tests/blackbox/.) The engine here is a script with fixed answers.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use icloud_notes::backend::{Backend, Event, Role};
use icloud_notes::engine::SyncEngine;
use icloud_notes::sync::{Kind, Started};
use icloud_notes::vault::Vault;

const ID: &str = "---\napple-note-id: id-q\n---\n";

struct World {
    dir: icloud_session::temp::TempDir,
    backend: Backend,
}

impl World {
    /// A cloned vault holding `Q.md` (tracked, with `body`), open in a
    /// backend whose engine tracks it and answers a pull with nothing new.
    fn new(body: &str) -> World {
        World::titled("in-body", body)
    }

    /// [`World::new`] in a vault whose titles are `title_mode`'s.
    fn titled(title_mode: &str, body: &str) -> World {
        let dir = icloud_session::temp::tempdir().unwrap();
        let vault = dir.path().join("vault");
        fs::create_dir_all(vault.join(".icloud-notes")).unwrap();
        fs::write(vault.join(".icloud-notes/state.json"), "{}").unwrap();
        fs::write(vault.join("Q.md"), format!("{ID}{body}")).unwrap();
        let engine = dir.path().join("engine");
        let info = format!(
            r#"{{"titleMode":"{title_mode}","defaultFolderDir":"","vault":"{}","notes":[{{"id":"id-q","file":"Q.md"}},{{"id":"id-r","file":"R.md","readOnlyReason":"is locked"}}]}}"#,
            vault.display()
        );
        let script = format!(
            "#!/bin/sh\ncase \"$*\" in\n*vault-info*) echo '{info}' ;;\n*--quiet*) echo \"$*\" >> ../ran; cat ../answer ;;\n*) echo '{{\"ok\":true,\"data\":{{\"added\":0}},\"summary\":\"pulled\"}}' ;;\nesac\n"
        );
        fs::write(&engine, script).unwrap();
        fs::set_permissions(&engine, fs::Permissions::from_mode(0o755)).unwrap();
        let mut backend = Backend::with_engine(
            Vault::at(vault.to_string_lossy()),
            Role::App,
            Some(SyncEngine::External(engine)),
        );
        backend.open_note("Q.md");
        assert_eq!(backend.current_note(), "Q.md");
        backend.take_events();
        World { dir, backend }
    }

    fn path(&self, file: &str) -> PathBuf {
        self.dir.path().join("vault").join(file)
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.path(file)).unwrap_or_default()
    }

    fn write(&self, file: &str, text: &str) {
        fs::write(self.path(file), text).unwrap();
    }

    /// Runs `kind`, which the engine answers with `answer`: the engine's words.
    fn run(&mut self, kind: Kind, answer: serde_json::Value) -> String {
        fs::write(self.dir.path().join("answer"), answer.to_string()).unwrap();
        let Started::Running(running) = self.backend.start(kind) else {
            panic!("the engine starts");
        };
        self.backend.finish(running.wait());
        let ran = fs::read_to_string(self.dir.path().join("ran")).unwrap();
        ran.lines().last().unwrap().to_string()
    }

    /// The edits kept for a process after this one.
    fn kept(&self) -> String {
        self.read(".icloud-notes/edited-in-notes.json")
            .split_whitespace()
            .collect()
    }

    /// A pull during which `meanwhile` happens: saves made in it wait.
    fn pull_with(&mut self, meanwhile: impl FnOnce(&mut World)) {
        let Started::Running(running) = self.backend.start(Kind::Pull) else {
            panic!("the engine starts");
        };
        meanwhile(self);
        let runs = self.backend.finish(running.wait());
        assert!(runs.len() == 1 && runs[0].ok && runs[0].command == "pull", "{runs:?}");
    }
}

fn exists(path: &Path) -> bool {
    path.exists()
}

#[test]
fn a_save_writes_the_body_under_the_id_block_and_keeps_the_notes_own_characters() {
    let mut w = World::new("# Q\nno\u{a0}break kept\u{2028}soft break\nlast\n");
    // An editor hands back a space and a newline for them.
    assert!(
        w.backend
            .save_note("# Q\nno break kept\nsoft break\nlast, edited\n", None)
    );
    assert_eq!(
        w.read("Q.md"),
        format!("{ID}# Q\nno\u{a0}break kept\u{2028}soft break\nlast, edited\n")
    );
    assert_eq!(w.backend.take_events(), [Event::VaultChanged]);
    // The same text again writes nothing.
    assert!(
        w.backend
            .save_note("# Q\nno break kept\nsoft break\nlast, edited\n", None)
    );
    assert_eq!(w.backend.take_events(), []);
}

#[test]
fn a_save_is_refused_once_the_file_changed_and_the_edits_are_merged_instead() {
    let mut w = World::new("# D\none\nbetween\ntwo\n");
    w.write("Q.md", &format!("{ID}# D\none\nbetween\nfrom iCloud\n"));
    assert!(!w.backend.save_note("# D\none, mine\nbetween\ntwo\n", None));
    assert_eq!(w.backend.take_events(), [Event::NoteChangedOnDisk]);
    assert_eq!(
        w.read("Q.md"),
        format!("{ID}# D\none\nbetween\nfrom iCloud\n"),
        "nothing was written over it"
    );
    // Edits to other lines merge on their own.
    assert!(
        w.backend
            .keep_edits_as_conflict("# D\none\nbetween\ntwo\n", "# D\none, mine\nbetween\ntwo\n")
    );
    assert_eq!(w.read("Q.md"), format!("{ID}# D\none, mine\nbetween\nfrom iCloud\n"));
    assert_eq!(w.backend.take_events(), [Event::VaultChanged]);
    // The same line changed on both sides becomes a block to pick from.
    w.write("Q.md", &format!("{ID}# D\none, theirs\nbetween\nfrom iCloud\n"));
    assert!(w.backend.keep_edits_as_conflict(
        "# D\none, mine\nbetween\nfrom iCloud\n",
        "# D\none, mine too\nbetween\nfrom iCloud\n"
    ));
    assert_eq!(
        w.read("Q.md"),
        format!(
            "{ID}# D\n<<<<<<< local\none, mine too\n||||||| base\none, mine\n=======\none, theirs\n>>>>>>> remote\n\
             between\nfrom iCloud\n"
        )
    );
    assert_eq!(w.backend.note_conflicts().len(), 1);
    assert_eq!(w.backend.take_events(), [], "a conflict is not worth a sync");
    // Nothing to keep when the file is what the editor started from.
    let loaded = w.backend.note_body().to_string();
    assert!(!w.backend.keep_edits_as_conflict(&loaded, "anything"));
}

#[test]
fn a_save_under_a_sync_waits_and_is_written_once_it_is_done() {
    let mut w = World::new("# Q\none\n\ntwo\n");
    // The sync leaves the note alone: saved as asked.
    w.pull_with(|w| {
        assert!(!w.backend.save_note("# Q\none, mine\n\ntwo\n", None), "it waits");
        assert_eq!(w.read("Q.md"), format!("{ID}# Q\none\n\ntwo\n"));
    });
    assert_eq!(w.read("Q.md"), format!("{ID}# Q\none, mine\n\ntwo\n"));
    assert!(
        w.backend
            .take_events()
            .contains(&Event::QueuedSaveWritten("# Q\none, mine\n\ntwo\n".into()))
    );
    // The sync changed the note: the edits are merged into what it wrote.
    w.pull_with(|w| {
        assert!(!w.backend.save_note("# Q\none, mine again\n\ntwo\n", None));
        w.write("Q.md", &format!("{ID}# Q\none, mine\n\ntwo from iCloud\n"));
    });
    assert_eq!(w.read("Q.md"), format!("{ID}# Q\none, mine again\n\ntwo from iCloud\n"));
    // An edit undone before the sync ends, or dropped by the window, leaves nothing to write.
    let before = w.read("Q.md");
    w.pull_with(|w| {
        w.backend.save_note("# Q\nan edit\n", None);
        let loaded = w.backend.note_body().to_string();
        w.backend.save_note(&loaded, None);
    });
    w.pull_with(|w| {
        w.backend.save_note("# Q\nan edit\n", None);
        w.backend.drop_queued_save();
    });
    assert_eq!(w.read("Q.md"), before);
}

#[test]
fn closing_stops_the_windows_own_sync_and_writes_the_save_that_waits_for_it() {
    let mut w = World::new("# Q\none\n");
    // A pull that would never end by itself.
    let engine = w.dir.path().join("engine");
    let script = fs::read_to_string(&engine).unwrap();
    fs::write(&engine, script.replace("*) echo", "*) exec sleep 600; echo")).unwrap();
    let Started::Running(running) = w.backend.start(Kind::Pull) else {
        panic!("the engine starts");
    };
    let stopper = running.stopper();
    let waiting = std::thread::spawn(move || running.wait());
    assert!(!w.backend.save_note("# Q\none, mine\n", None), "it waits");
    assert!(w.backend.close_writes_queued_save());
    stopper.stop();
    w.backend.write_queued_save_on_close();
    assert_eq!(w.read("Q.md"), format!("{ID}# Q\none, mine\n"));
    assert!(!w.backend.sync_running());
    assert_ne!(waiting.join().unwrap().exit_code, 0, "the run was killed");
    // Stopping a run that is over already does nothing.
    stopper.stop();
}

#[test]
fn a_waiting_save_is_merged_from_the_text_its_editor_started_from() {
    // The note was loaded again under the sync before the window saved: its
    // save names the text the editor started from, so the reloaded note is
    // not taken for it and what changed in between is kept.
    let loaded = "# Q\none\n\ntwo\n";
    let mut w = World::new(loaded);
    w.pull_with(|w| {
        w.write("Q.md", &format!("{ID}# Q\none\n\ntwo from iCloud\n"));
        w.backend.refresh();
        assert!(!w.backend.save_note("# Q\none, mine\n\ntwo\n", Some(loaded)));
    });
    assert_eq!(w.read("Q.md"), format!("{ID}# Q\none, mine\n\ntwo from iCloud\n"));
    // Without an editor's, a save queued again keeps the base of the first.
    w.write("Q.md", &format!("{ID}{loaded}"));
    w.backend.refresh();
    w.pull_with(|w| {
        w.backend.save_note("# Q\none, mine\n\ntwo\n", None);
        w.write("Q.md", &format!("{ID}# Q\none\n\ntwo from iCloud\n"));
        w.backend.refresh();
        w.backend.save_note("# Q\none, mine and more\n\ntwo\n", None);
    });
    assert_eq!(
        w.read("Q.md"),
        format!("{ID}# Q\none, mine and more\n\ntwo from iCloud\n")
    );
}

#[test]
fn edits_follow_a_note_the_sync_moved_and_outlive_one_it_deleted() {
    let mut w = World::new("# Moving\none\n\ntwo\n");
    fs::create_dir(w.path("Elsewhere")).unwrap();
    // Moved and retitled by the pull: found again by its id.
    w.pull_with(|w| {
        assert!(!w.backend.save_note("# Moving\none\n\ntwo, mine\n", None));
        fs::remove_file(w.path("Q.md")).unwrap();
        w.write("Elsewhere/Moved.md", &format!("{ID}# Moved\none\n\ntwo\n"));
    });
    assert_eq!(
        (w.backend.current_folder(), w.backend.current_note()),
        ("Elsewhere", "Moved.md")
    );
    assert_eq!(w.read("Elsewhere/Moved.md"), format!("{ID}# Moved\none\n\ntwo, mine\n"));
    // Deleted by the pull: the edits become a note of their own, without the id.
    w.backend.take_events();
    w.pull_with(|w| {
        assert!(!w.backend.save_note("# Moved\none, kept\n\ntwo, mine\n", None));
        fs::remove_file(w.path("Elsewhere/Moved.md")).unwrap();
    });
    assert_eq!(w.backend.current_note(), "Moved (unsaved edits).md");
    assert_eq!(
        w.read("Elsewhere/Moved (unsaved edits).md"),
        "# Moved\none, kept\n\ntwo, mine\n"
    );
    let told = w.backend.take_events();
    assert!(
        told.contains(&Event::EditsKeptAsNote(
            "\"Moved\" was deleted elsewhere, so your unsaved edits are in a new note, \"Moved (unsaved edits)\"."
                .into()
        )),
        "{told:?}"
    );
    assert!(w.backend.sync_log().contains("was deleted elsewhere"));
}

#[test]
fn edits_are_never_merged_into_a_note_that_holds_a_conflict() {
    let loaded = "# Clash\nline\n";
    let mut w = World::new(loaded);
    let theirs = format!("{ID}# Clash\n<<<<<<< local\na\n=======\nb\n>>>>>>> remote\n");
    w.write("Q.md", &theirs);
    assert!(w.backend.keep_edits_as_conflict(loaded, "# Clash\nline, mine\n"));
    assert_eq!(w.read("Q.md"), theirs, "the note is left as it is");
    assert_eq!(w.read("Clash (unsaved edits).md"), "# Clash\nline, mine\n");
    assert_eq!(w.backend.current_note(), "Clash (unsaved edits).md");
    let told = w.backend.take_events();
    assert!(
        told.contains(&Event::EditsKeptAsNote(
            "\"Clash\" has an unresolved conflict, so your unsaved edits were not merged into it. They are in a new note, \
             \"Clash (unsaved edits)\", and \"Clash\" is unchanged."
                .into()
        )),
        "{told:?}"
    );
    // A second time the name is taken: a number tells them apart.
    w.backend.open_note("Q.md");
    assert!(w.backend.keep_edits_as_conflict(loaded, "# Clash\nline, mine again\n"));
    assert!(exists(&w.path("Clash (unsaved edits 2).md")));
}

#[test]
fn a_save_warns_of_what_it_would_cost_in_icloud() {
    let mut w = World::new("# Pics\n![pic.png](attachments/pic.png)\n[doc.pdf](attachments/doc.pdf)\n");
    w.write("Copy.md", &format!("{ID}# A copy\n"));
    w.write(
        "Copy.sync-conflict-20260101-101010-ABCDEFG.md",
        &format!("{ID}# Syncthing's\n"),
    );
    fs::create_dir(w.path("attachments")).unwrap();
    w.write("attachments/pic.png", "png");
    w.write("attachments/doc.pdf", "pdf");
    w.backend.refresh();
    let twin = "Another note in this folder (Copy.md) carries the same apple-note-id. Pushing two files with one id is \
                ambiguous, so keep only one.";
    let both = "# Pics\n![pic.png](attachments/pic.png)\n[doc.pdf](attachments/doc.pdf)\nmore\n";
    assert_eq!(w.backend.save_warning(both), twin);
    assert_eq!(w.backend.removed_attachments(both), [] as [&str; 0]);
    assert_eq!(
        w.backend.save_warning("# Pics\n[doc.pdf](attachments/doc.pdf)\n"),
        format!("{twin}\n\nThis removes the attachment pic.png from this note on all your devices.")
    );
    assert_eq!(
        w.backend.save_warning("# Pics\n<<<<<<< x\n"),
        format!(
            "Unresolved conflict markers present. Push will refuse this note until they are resolved.\n\n{twin}\n\nThis \
             removes the attachments pic.png, doc.pdf from this note on all your devices."
        )
    );
    // With the copy gone only Syncthing's is left, which the engine never syncs.
    fs::remove_file(w.path("Copy.md")).unwrap();
    w.backend.refresh();
    assert_eq!(w.backend.save_warning(both), "");
}

#[test]
fn a_read_only_note_is_never_written() {
    let mut w = World::new("# Q\n");
    w.write("R.md", "---\napple-note-id: id-r\n---\n# Locked\n");
    w.backend.refresh();
    w.backend.open_note("R.md");
    assert_eq!(w.backend.read_only_reason(), "is locked");
    assert_eq!(w.backend.note_flags("R.md"), ["read-only"]);
    assert!(w.backend.save_note("# Locked\nedited\n", None), "nothing to save");
    assert!(!w.backend.keep_edits_as_conflict("x", "y"));
    assert_eq!(w.backend.rename_current_note("New").unwrap_err().code, "read_only");
    assert_eq!(w.backend.move_current_note("").unwrap_err().code, "read_only");
    assert_eq!(w.read("R.md"), "---\napple-note-id: id-r\n---\n# Locked\n");
}

#[test]
fn a_pdf_is_laid_out_by_whoever_can_and_never_over_another() {
    let mut w = World::new("# Q\ntext\n");
    let laid_out = std::cell::RefCell::new(Vec::new());
    let render = |markdown: &str, pdf: &Path| {
        laid_out.borrow_mut().push(markdown.to_string());
        fs::write(pdf, "pdf")
    };
    assert_eq!(w.backend.export_pdf(&render).unwrap(), w.path("Q.pdf"));
    assert_eq!(*laid_out.borrow(), ["# Q\ntext\n"], "the body, without the id block");
    let refused = w.backend.export_pdf(&render).unwrap_err();
    assert_eq!(
        (refused.code, refused.message.as_str()),
        ("exists", "Already exists (not overwritten): Q.pdf")
    );
    assert_eq!((laid_out.borrow().len(), w.read("Q.pdf").as_str()), (1, "pdf"));
    // A renderer that fails, or says it worked and wrote nothing.
    fs::remove_file(w.path("Q.pdf")).unwrap();
    let mut cannot = |render: &dyn Fn(&str, &Path) -> std::io::Result<()>| {
        let refused = w.backend.export_pdf(render).unwrap_err();
        assert_eq!(
            (refused.code, refused.message.as_str()),
            ("error", "Could not write the PDF.")
        );
    };
    cannot(&|_, _| Err(std::io::Error::other("no printer")));
    cannot(&|_, _| Ok(()));
    // A note titled by its file's name gets the title as a heading.
    let mut w = World::titled("filename", "text\n");
    w.backend.export_pdf(&render).unwrap();
    assert_eq!(laid_out.borrow().last().unwrap(), "# Q\n\ntext\n");
}

#[test]
fn the_tree_lists_every_note_newest_first() {
    let mut w = World::new("# Q\n");
    fs::create_dir(w.path("Work")).unwrap();
    w.write("Work/Older.md", "# Older\n");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    fs::File::options()
        .write(true)
        .open(w.path("Work/Older.md"))
        .unwrap()
        .set_modified(old)
        .unwrap();
    w.backend.refresh();
    let notes = w.backend.all_notes();
    let listed: Vec<(&str, &str, &str)> = notes
        .iter()
        .map(|n| (n.path.as_str(), n.folder.as_str(), n.title.as_str()))
        .collect();
    assert_eq!(listed, [("Q.md", "", "Q"), ("Work/Older.md", "Work", "Older")]);
    let rows = icloud_notes::notetree::rows(
        w.backend.folders(),
        w.backend.folder_note_counts(),
        &notes,
        &["Work".to_string()],
        false,
        &[],
    );
    let shown: Vec<(&str, usize, i64, bool)> = rows
        .iter()
        .map(|r| (r.folder.as_str(), r.depth, r.count, r.note.is_some()))
        .collect();
    assert_eq!(
        shown,
        [
            ("", 0, 2, false),
            (".", 0, 1, false),
            ("Work", 0, 1, false),
            ("Work", 1, 0, true)
        ]
    );
}

/// "Notes", the default folder, as Notes shows it: an entry of its own right
/// after All Notes, holding the notes outside any folder and no folder's, its
/// count theirs; it cannot be renamed or deleted and holds no folder; a note
/// made in All Notes goes into it, and a note moved to it leaves its folder.
#[test]
fn notes_is_the_default_folder_beside_all_notes() {
    let mut w = World::new("# Q\n");
    fs::create_dir(w.path("Work")).unwrap();
    w.write("Work/Plan.md", "# Plan\n");
    let b = &mut w.backend;
    b.refresh();
    assert_eq!(b.folders(), ["", ".", "Work"]);
    assert_eq!(b.default_folder(), ".");
    let counts = b.folder_note_counts();
    assert_eq!((counts[""], counts["."], counts["Work"]), (2, 1, 1));

    b.set_current_folder(".");
    assert_eq!(b.notes(), ["Q.md"]);
    assert!(b.rename_current_folder("Other").is_err());
    assert!(b.delete_current_folder().is_err());
    assert_eq!(b.folders(), ["", ".", "Work"]);
    // A folder made with Notes open is made at the top, not in it.
    b.new_folder("Trips");
    assert!(w.path("Trips").is_dir());
    let b = &mut w.backend;
    assert_eq!(b.folders(), ["", ".", "Trips", "Work"]);

    // Made in All Notes: in Notes.
    b.set_current_folder("");
    b.new_note("Fresh");
    assert!(w.path("Fresh.md").is_file());
    let b = &mut w.backend;
    b.set_current_folder(".");
    let mut notes = b.notes().to_vec();
    notes.sort();
    assert_eq!(notes, ["Fresh.md", "Q.md"]);

    // Moved to Notes: out of its folder, to the top.
    b.set_current_folder("Work");
    b.open_note("Plan.md");
    b.move_current_note(".").unwrap();
    assert_eq!((b.current_folder(), b.current_path().as_str()), (".", "Plan.md"));
    assert!(w.path("Plan.md").is_file() && !w.path("Work/Plan.md").exists());
    // Already there, from All Notes: nothing moves, and nothing is refused.
    let b = &mut w.backend;
    b.set_current_folder("");
    b.open_note("Q.md");
    b.move_current_note(".").unwrap();
    assert_eq!(b.current_path(), "Q.md");
    assert!(w.path("Q.md").is_file());
}

#[test]
fn the_windows_search_reads_the_first_notes_and_hands_them_to_recall() {
    let dir = icloud_session::temp::tempdir().unwrap();
    let vault = dir.path().join("vault");
    fs::create_dir_all(&vault).unwrap();
    let most = icloud_notes::backend::WINDOW_SEARCH_NOTES;
    for n in 0..=most {
        fs::write(vault.join(format!("N{n}.md")), format!("# Note {n}\nneedle\n")).unwrap();
    }
    let mut b = Backend::with_engine(Vault::at(vault.to_string_lossy()), Role::App, None);
    // The full vault search finds every matching note without a 100-hit cap;
    // search_vault_upto stops when the caller asks for fewer.
    assert_eq!(b.search_vault("needle").len(), most + 1);
    assert_eq!(b.search_vault_upto("needle", 100).len(), 100);
    // The window reads no more than its share, says so whether or not Recall is present,
    // and keeps every hit among the scanned notes.
    let found = b.search_window("needle", true);
    assert!(found.truncated);
    assert_eq!((found.hits.len(), found.read.len()), (most, most));
    assert_eq!(
        found.read[0].text,
        format!("# Note {}\nneedle\n", found.read[0].path[1..].trim_end_matches(".md"))
    );
    let alone = b.search_window("~ needle", false);
    assert!(alone.truncated && alone.read.is_empty());
    assert_eq!(alone.hits, found.hits);
    assert!(
        b.search_window("~n", false).hits.is_empty(),
        "one character is no query"
    );
}

#[test]
fn search_finds_matches_past_one_megabyte_in_large_notes() {
    let dir = icloud_session::temp::tempdir().unwrap();
    let vault = dir.path().join("vault");
    fs::create_dir_all(&vault).unwrap();
    let mut big = String::from("# Big\n");
    big.push_str(&"a".repeat(1024 * 1024 + 128));
    big.push_str("\ntailneedle\n");
    fs::write(vault.join("Big.md"), big).unwrap();
    let mut b = Backend::with_engine(Vault::at(vault.to_string_lossy()), Role::App, None);
    assert_eq!(b.search_vault("tailneedle").len(), 1);
    let win = b.search_window("tailneedle", false);
    assert_eq!(win.hits.len(), 1);
    assert!(!win.truncated);
}

#[test]
fn a_run_waits_for_another_processs_lock_and_saves_wait_with_it() {
    let mut w = World::new("# Q\none\n");
    let lock = icloud_notes::vault::Vault::at(w.dir.path().join("vault").to_string_lossy()).lock_path();
    let mut other = icloud_notes::lock::VaultLock::new(lock);
    assert_eq!(other.try_lock("a background sync"), icloud_notes::lock::Taken::Locked);
    assert!(matches!(w.backend.begin(Kind::Pull), Started::Waiting));
    assert!(w.backend.sync_running());
    assert!(!w.backend.save_note("# Q\none, mine\n", None), "it waits");
    assert!(matches!(w.backend.go_on(), Started::Waiting), "the lock is still taken");
    assert_eq!(w.read("Q.md"), format!("{ID}# Q\none\n"));
    assert!(
        !w.backend.close_writes_queued_save(),
        "the run is not this process's to stop"
    );
    other.release();
    drop(other);
    // Another test's child, between its fork and its exec, still holds a copy of the released lock for a moment.
    let free_by = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let running = loop {
        match w.backend.go_on() {
            Started::Running(running) => break running,
            Started::Waiting if std::time::Instant::now() < free_by => std::thread::yield_now(),
            _ => panic!("the engine starts once the lock is free"),
        }
    };
    assert!(w.backend.holds_lock());
    w.backend.finish(running.wait());
    assert_eq!(w.read("Q.md"), format!("{ID}# Q\none, mine\n"));
    assert!(matches!(w.backend.go_on(), Started::Nothing), "no run waits");
}

const STEP: Kind = Kind::Background { every_secs: 60 };

fn nothing_due(commit: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"synced": false, "step": "idle", "commit": commit, "uncommitted": []})
}

#[test]
fn the_open_note_is_committed_once_it_is_left() {
    let mut w = World::new("# Q\none\n");
    let made = || nothing_due(serde_json::json!({"ok": true, "lines": ["Committed"]}));
    w.backend.lock_vault();
    w.backend.set_writing(true);
    assert!(w.backend.save_note("# Q\none, mine\n", None));
    w.backend.new_folder("Plans");
    // Being written, the note is left out; what else changed here is not.
    assert_eq!(w.run(STEP, made()), "--quiet background --every 60 --commit Plans");
    assert!(w.backend.has_edits_to_commit());
    assert_eq!(w.kept(), r#"["Q.md"]"#);
    // A sync asked for takes it; so does any once the note is left.
    assert_eq!(
        w.run(
            Kind::Sync,
            serde_json::json!({"commit": {"ok": false, "error": {"code": "internal", "message": "no"}}})
        ),
        "--quiet sync --committed --commit Q.md"
    );
    assert_eq!(w.kept(), r#"["Q.md"]"#, "the commit failed: the next run tries again");
    w.backend.set_current_folder("Plans");
    assert_eq!(w.run(STEP, made()), "--quiet background --every 60 --commit Q.md");
    assert!(!w.backend.has_edits_to_commit());
    assert_eq!(w.kept(), "");
    assert_eq!(
        w.run(STEP, nothing_due(serde_json::Value::Null)),
        "--quiet background --every 60"
    );
}

#[test]
fn what_others_changed_waits_for_a_commit_of_everything() {
    let mut w = World::new("# Q\none\n");
    let changes = serde_json::json!({"synced": false, "step": "idle", "uncommitted": [
        {"kind": "update", "file": "Q.md"}, {"kind": "move", "file": "Work/R.md", "previousFile": "R.md"}
    ]});
    w.run(STEP, changes);
    let files = |w: &World| -> Vec<String> { w.backend.uncommitted().iter().map(|c| c.file.clone()).collect() };
    assert_eq!(files(&w), ["Q.md", "Work/R.md"]);
    // The window's own edit is not one of them: its next sync commits it.
    assert!(w.backend.save_note("# Q\none, mine\n", None));
    assert_eq!(files(&w), ["Work/R.md"]);
    w.backend.commit_everything("Sort the notes");
    assert_eq!(files(&w), [""; 0]);
    let refused = serde_json::json!({"ok": false, "error": {"code": "too_many_deletions", "message": "most"}});
    w.run(Kind::Sync, serde_json::json!({"commit": refused}));
    // Allowed, once, the same commit deletes most of the notes.
    w.backend.allow_deletions();
    let all = "--quiet sync --committed --commit . --commit Q.md --message Sort the notes";
    assert_eq!(
        w.run(Kind::Sync, serde_json::json!({"commit": {"ok": true, "lines": []}})),
        format!("{all} --yes")
    );
    assert!(!w.backend.has_edits_to_commit());
}

#[test]
fn a_window_takes_up_what_the_last_one_could_not_commit() {
    let mut w = World::new("# Q\none\n");
    w.write(".icloud-notes/edited-in-notes.json", r#"["Q.md"]"#);
    assert!(!w.backend.has_edits_to_commit());
    w.backend.lock_vault();
    assert!(w.backend.has_edits_to_commit());
}
