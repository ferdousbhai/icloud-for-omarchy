//! The commands that change the vault's files from the CLI: `attachment add`,
//! `attachment delete`, and `export`. Notes and folders themselves are plain
//! files and directories in the vault.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use serde_json::json;

use crate::world::{USAGE_HINT, World};

const ALPHA: &str = "---\napple-note-id: id-a\n---\n# Alpha\n- [ ] milk\n- eggs\nplain line\n";

/// The names in a directory, sorted.
fn names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = match fs::read_dir(dir) {
        Ok(entries) => entries.map(|e| e.unwrap().file_name().into_string().unwrap()).collect(),
        Err(_) => Vec::new(),
    };
    names.sort();
    names
}

// ---- attach, detach -------------------------------------------------------------

#[test]
fn attach_copies_the_file_beside_the_note_and_links_it() {
    let Some(w) = World::seeded() else { return };
    let source = |name: &str, bytes: &[u8]| {
        let path = w.scratch().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    };
    let png = b"\x89PNG\r\n\x1a\n\0binary";
    let photo = source("photo.PNG", png);
    fs::set_permissions(&photo, fs::Permissions::from_mode(0o444)).unwrap();
    let attached = w.run([
        "attachment".as_ref(),
        "add".as_ref(),
        "alpha".as_ref(),
        photo.as_os_str(),
    ]);
    assert_eq!(
        attached.ok(),
        json!({
            "action": "attach",
            "path": "Notes/Alpha.md",
            "file": "Notes/attachments/photo.PNG",
            "link": "![photo.PNG](attachments/photo.PNG)",
        })
    );
    assert_eq!(
        attached.summary(),
        "Attached photo.PNG to Notes/Alpha.md; not committed"
    );
    assert_eq!(fs::read(w.path("Notes/attachments/photo.PNG")).unwrap(), png);
    assert_eq!(
        w.read("Notes/Alpha.md"),
        format!("{ALPHA}![photo.PNG](attachments/photo.PNG)\n")
    );
    assert!(photo.exists(), "the source stays");
    // The copy can be written by its owner, whatever the source allowed.
    let mode = fs::metadata(w.path("Notes/attachments/photo.PNG"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o600, 0o600);
    // A name already taken there: another one, never over the file.
    let second = source("other/photo.PNG", b"second");
    let again = w
        .json([
            "attachment".as_ref(),
            "add".as_ref(),
            "Notes/Alpha.md".as_ref(),
            second.as_os_str(),
        ])
        .ok();
    assert_eq!(again["file"], "Notes/attachments/photo 2.PNG");
    assert_eq!(again["link"], "![photo 2.PNG](attachments/photo%202.PNG)");
    let third = w
        .json([
            "attachment".as_ref(),
            "add".as_ref(),
            "alpha".as_ref(),
            second.as_os_str(),
        ])
        .ok();
    assert_eq!(third["file"], "Notes/attachments/photo 3.PNG");
    assert_eq!(fs::read(w.path("Notes/attachments/photo.PNG")).unwrap(), png);
    assert_eq!(fs::read(w.path("Notes/attachments/photo 2.PNG")).unwrap(), b"second");
    assert_eq!(
        names(&w.path("Notes/attachments")),
        ["photo 2.PNG", "photo 3.PNG", "photo.PNG"]
    );
    // A note whose body does not end its last line gets the link on its own.
    w.write("Notes/Open.md", "# Open\nno newline");
    w.json([
        "attachment".as_ref(),
        "add".as_ref(),
        "Notes/Open.md".as_ref(),
        second.as_os_str(),
    ])
    .ok();
    assert_eq!(
        w.read("Notes/Open.md"),
        "# Open\nno newline\n![photo 4.PNG](attachments/photo%204.PNG)\n"
    );
}

#[test]
fn attach_links_a_file_the_way_the_engine_reads_it() {
    let Some(w) = World::seeded() else { return };
    let link = |name: &str| {
        let path = w.scratch().join(name);
        fs::write(&path, "x").unwrap();
        w.json([
            "attachment".as_ref(),
            "add".as_ref(),
            "alpha".as_ref(),
            path.as_os_str(),
        ])
        .ok()["link"]
            .as_str()
            .unwrap()
            .to_string()
    };
    // Images are embedded, other files linked.
    for image in [
        "a.png", "b.jpg", "c.JPEG", "d.heic", "e.tiff", "f.tif", "g.gif", "h.webp",
    ] {
        assert_eq!(link(image), format!("![{image}](attachments/{image})"));
    }
    for other in ["i.svg", "j.pdf", "k.txt", "noext", ".png"] {
        assert_eq!(link(other), format!("[{other}](attachments/{other})"));
    }
    assert_eq!(
        link("plan [v1] (a).pdf"),
        "[plan \\[v1\\] (a).pdf](attachments/plan%20%5Bv1%5D%20(a).pdf)"
    );
    assert_eq!(
        link("receipt (1).png"),
        "![receipt (1).png](attachments/receipt%20(1).png)"
    );
    assert_eq!(
        link("open (paren.txt"),
        "[open (paren.txt](attachments/open%20%28paren.txt)"
    );
    assert_eq!(
        link("back)(wards.txt"),
        "[back)(wards.txt](attachments/back%29%28wards.txt)"
    );
    assert_eq!(
        link("back\\slash.txt"),
        "[back\\\\slash.txt](attachments/back%5Cslash.txt)"
    );
    assert_eq!(
        link("zażółć & co #1!.txt"),
        "[zażółć & co #1!.txt](attachments/za%C5%BC%C3%B3%C5%82%C4%87%20%26%20co%20%231!.txt)"
    );
    assert_eq!(link("it's*~-_.txt"), "[it's*~-_.txt](attachments/it's*~-_.txt)");
}

#[test]
fn attach_refuses_and_changes_nothing() {
    let Some(w) = World::seeded() else { return };
    let scratch = w.scratch().display().to_string();
    let source = |name: &str, bytes: &[u8]| {
        let path = w.scratch().join(name);
        fs::write(&path, bytes).unwrap();
        path.display().to_string()
    };
    let photo = source("photo.png", b"png");
    let (message, hint) = w.json(["attachment", "add", "grid", &photo]).fails("read_only");
    assert_eq!(message, "Work/Grid.md is read-only here: this note is too large");
    assert_eq!(hint, "Add the attachment in Apple Notes; it still syncs here.");
    let (message, hint) = w
        .json(["attachment", "add", "alpha", &format!("{scratch}/nope.png")])
        .fails("not_found");
    assert_eq!(
        (message, hint.as_str()),
        (format!("no file \"{scratch}/nope.png\""), "")
    );
    w.json(["attachment", "add", "no such note", &photo]).fails("not_found");
    let (message, _) = w
        .json(["attachment", "add", "alpha", &format!("{scratch}/home")])
        .fails("error");
    assert_eq!(message, format!("cannot read {scratch}/home: not a regular file"));
    let locked = source("locked.txt", b"secret");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let (message, _) = w.json(["attachment", "add", "alpha", &locked]).fails("error");
    assert_eq!(message, format!("cannot read {locked}: Permission denied"));
    let empty = source("empty.txt", b"");
    let (message, _) = w.json(["attachment", "add", "alpha", &empty]).fails("error");
    assert_eq!(message, format!("{empty} is empty: there is nothing to attach"));
    let long = format!("{}.txt", "n".repeat(197));
    for name in ["tab\tname.txt", long.as_str()] {
        let (message, hint) = w
            .json(["attachment", "add", "alpha", &source(name, b"x")])
            .fails("usage");
        assert_eq!(
            message,
            format!(
                "\"{name}\" cannot be an attachment's name: rename the file first (no control characters, at most 200 bytes)"
            )
        );
        assert_eq!(hint, USAGE_HINT);
    }
    w.write("Work/Spare.md", "# Spare\n");
    let longest = format!("{}.txt", "n".repeat(196));
    let longest_src = source(&longest, b"x");
    w.json(["attachment", "add", "Work/Spare.md", &longest_src]).ok();
    assert_eq!(w.read("Notes/Alpha.md"), ALPHA);
    assert!(!w.exists("Notes/attachments"));
    assert_eq!(names(&w.path("Work/attachments")), [longest.as_str(), "pic.png"]);
    let (message, hint) = w
        .json(["attachment", "add", "Work/Spare.md", &longest_src])
        .fails("usage");
    assert!(message.contains("at most 200 bytes"), "{message}");
    assert_eq!(hint, USAGE_HINT);
    assert_eq!(names(&w.path("Work/attachments")), [longest.as_str(), "pic.png"]);
}

#[test]
fn attach_refuses_more_than_the_engine_uploads() {
    let Some(w) = World::seeded() else { return };
    let big = w.scratch().join("big.bin");
    fs::File::create(&big).unwrap().set_len(100 * 1024 * 1024 + 1).unwrap();
    let (message, hint) = w
        .json(["attachment".as_ref(), "add".as_ref(), "alpha".as_ref(), big.as_os_str()])
        .fails("error");
    assert_eq!(
        message,
        format!(
            "{} is larger than 100 MB, the most that can be added as an attachment",
            big.display()
        )
    );
    assert_eq!(hint, "Add it in Apple Notes instead.");
    assert!(!w.exists("Notes/attachments/big.bin"));
}

#[test]
fn detach_takes_the_link_out_and_leaves_the_file() {
    let Some(w) = World::seeded() else { return };
    w.write("Work/attachments/two.pdf", "pdf");
    w.write(
        "Work/Pics.md",
        "---\napple-note-id: id-p\n---\n# Pics\n![pic.png](attachments/pic.png)\nsee [two](attachments/two.pdf) here\n",
    );
    let before = w.read("Work/Pics.md");
    let (message, hint) = w.json(["attachment", "delete", "pics", "pic.png"]).fails("usage");
    assert_eq!(
        message,
        "icloud notes attachment delete asks before it deletes, and nobody can be asked here; nothing was deleted"
    );
    assert_eq!(
        hint,
        "Nothing was deleted. Try: `icloud notes attachment delete ... --dry-run` to preview, or confirm with the user and pass `--yes`"
    );
    let (message, hint) = w
        .json(["attachment", "delete", "pics", "nope.png", "--yes"])
        .fails("not_found");
    assert_eq!(message, "Work/Pics.md has no attachment named \"nope.png\"");
    assert_eq!(hint, "Its attachments: pic.png, two.pdf.");
    let (_, hint) = w
        .json(["attachment", "delete", "alpha", "x.png", "--yes"])
        .fails("not_found");
    assert_eq!(hint, "The note has no attachments.");
    let (message, hint) = w
        .json(["attachment", "delete", "grid", "x.png", "--yes"])
        .fails("read_only");
    assert_eq!(message, "Work/Grid.md is read-only here: this note is too large");
    assert_eq!(
        hint,
        "Remove the attachment in Apple Notes; the change still syncs here."
    );
    w.json(["attachment", "delete", "no such note", "x", "--yes"])
        .fails("not_found");
    assert_eq!(w.read("Work/Pics.md"), before);
    let detached = w.run(["attachment", "delete", "pics", "pic.png", "--yes"]);
    assert_eq!(
        detached.ok(),
        json!({"action": "detach", "path": "Work/Pics.md", "file": "Work/attachments/pic.png"})
    );
    assert_eq!(
        detached.summary(),
        "Removed the attachment pic.png from Work/Pics.md; not committed"
    );
    assert_eq!(
        w.read("Work/Pics.md"),
        "---\napple-note-id: id-p\n---\n# Pics\nsee [two](attachments/two.pdf) here\n"
    );
    w.json(["attachment", "delete", "pics", "two.pdf", "--yes"]).ok();
    assert_eq!(
        w.read("Work/Pics.md"),
        "---\napple-note-id: id-p\n---\n# Pics\nsee  here\n"
    );
    assert_eq!(names(&w.path("Work/attachments")), ["pic.png", "two.pdf"]);
}

#[test]
fn a_note_that_cannot_be_written_is_never_replaced() {
    for mode in [0o444, 0o000] {
        let Some(w) = World::seeded() else { return };
        let note = w.path("Notes/Alpha.md");
        let set = |mode: u32| fs::set_permissions(&note, fs::Permissions::from_mode(mode)).unwrap();
        set(0o000);
        if fs::read(&note).is_ok() {
            return; // root, whom no permissions stop
        }
        set(mode);
        let picture = w.scratch().join("picture.png");
        fs::write(&picture, "png").unwrap();
        let (message, _) = w
            .json(["attachment", "add", "Notes/Alpha.md", picture.to_str().unwrap()])
            .fails("error");
        assert_eq!(message, "could not write Notes/Alpha.md", "{mode:o}");
        set(0o644);
        assert_eq!(w.read("Notes/Alpha.md"), ALPHA, "{mode:o}");
        assert_eq!(names(&w.path("Notes")), ["Alpha.md", "Twin.md", "attachments"]);
        assert_eq!(names(&w.path("Notes/attachments")), [""; 0]);
    }
}

// ---- export-pdf -----------------------------------------------------------------

#[test]
fn export_pdf_writes_a_pdf_beside_the_note_once() {
    let Some(w) = World::seeded() else { return };
    let pdf = w.path("Notes/Alpha.pdf");
    let exported = w.run(["export", "alpha"]);
    assert_eq!(
        exported.ok(),
        json!({"action": "export-pdf", "path": "Notes/Alpha.md", "pdf": pdf})
    );
    assert_eq!(exported.summary(), pdf.display().to_string());
    assert!(fs::read(&pdf).unwrap().starts_with(b"%PDF-"));
    let (message, hint) = w.json(["export", "alpha"]).fails("exists");
    assert_eq!(
        (message.as_str(), hint.as_str()),
        ("Already exists (not overwritten): Alpha.pdf", "")
    );
    fs::remove_file(&pdf).unwrap();
    assert_eq!(w.text(["export", "alpha"]).out, format!("{}\n", pdf.display()));
    fs::remove_file(&pdf).unwrap();
    assert_eq!(
        w.run(["--ids-only", "export", "Notes/Alpha.md"]).out,
        format!("{}\n", pdf.display())
    );
    assert_eq!(w.read("Notes/Alpha.md"), ALPHA);
    let headless = w.cmd(["export", "grid"]).run();
    assert_eq!(headless.ok()["pdf"], json!(w.path("Work/Grid.pdf")));
}
